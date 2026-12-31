// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { emptyPromptDraft, hasLargeDraftAttachments, holdUnsentPrompt, isExternalDraftAttachment, markUnsentPromptDispatched, PROMPT_UPLOAD_ATTACHMENT_PREFIX, promptDraftId, readPromptDraft, readUnacceptedPrompt, recoverUnsentPrompts, refuseUnsentPrompt, releaseUnsentPrompt, savePromptDraft, withoutExternalDraftAttachments, type PromptDraft } from "./drafts.js"
import { storedDraftAttachmentUrls, storedDraftDestinations } from "./draft-blob-index.js"
import type { ClientStorage } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"

const limit = 2 * 1024 * 1024
const bytes = (draft: PromptDraft) => draft.attachments.reduce((sum, file) => sum + Math.ceil((file.contents_base64?.length ?? 0) * 3 / 4), 0)
const file = (name: string, length = 1_500_000) => ({ filename: name, url: `attachment/${name}`, mime: "text/plain", contents_base64: "A".repeat(length) })
const join = (...drafts: PromptDraft[]): PromptDraft => ({ text: drafts.map(draft => draft.text).filter(Boolean).join("\n\n"), attachments: drafts.flatMap(draft => draft.attachments) })
function memory(values = new Map<string, string>()) {
  let fail = false
  let quota = Infinity
  let randomFailure = () => false
  const storage: ClientStorage = {
    read: key => values.has(key.name) ? key.parse(values.get(key.name)!) : undefined,
    write: (key, value) => {
      const serialized = key.serialize(value)
      const draft = (value as { draft?: PromptDraft }).draft
      if (fail || randomFailure() || (draft && bytes(draft) > limit) || [...values].reduce((sum, [name, text]) => sum + (name === key.name ? 0 : text.length), serialized.length) > quota) return { saved: false, reason: "storage full" }
      values.set(key.name, serialized)
      return { saved: true }
    },
  }
  return { storage, values, fail: (next: boolean) => { fail = next }, quota: (next: number) => { quota = next }, randomFailure: (next: () => boolean) => { randomFailure = next } }
}
type Part = { sendId: string; draft: PromptDraft }
function record(values: Map<string, string>, id = "target"): { draft: PromptDraft; recovery: Part[] } {
  const value = [...values].find(([key]) => key.endsWith(`:${encodeURIComponent(id)}`) && key.startsWith("chariox.os.v1.prompt:"))?.[1]
  return value ? JSON.parse(value) : { draft: emptyPromptDraft, recovery: [] }
}
const tokens = (drafts: readonly PromptDraft[]) => new Set(drafts.flatMap(draft => [...draft.text.matchAll(/T\d+/g)].map(match => match[0]!).concat(draft.attachments.map(attachment => attachment.filename!))))
const all = (values: Map<string, string>) => { const value = record(values); return tokens([value.draft, ...value.recovery.map(part => part.draft)]) }
const sorted = (set: ReadonlySet<string>) => [...set].sort()

const transitions = [
  ["type", "replace saved draft only after success"],
  ["attach", "keep the prior saved draft at the cap"],
  ["send", "move draft and recovery into pending parts atomically"],
  ["acknowledge", "retire only the admitted send"],
  ["refuse", "retain reserved parts through refusal"],
  ["resend", "replace prior recovery parts in the same write"],
  ["edit", "retire restored parts only with the edited draft"],
  ["clear", "retire visible parts only with the cleared draft"],
  ["reload", "offer all retained parts without a combined capped write"],
  ["quota failure", "keep every pre-existing durable byte"],
  ["dispatch", "reserve refusal bytes before admission"],
] as const

test("the machine's copy of a draft holds the words on their way, and their files as long as they fit", () => {
  const { storage } = memory()
  const sent = { text: "sent", attachments: [file("a")] }, since = { text: "since", attachments: [] }, large = { text: "large", attachments: [file("b")] }
  holdUnsentPrompt(storage, "person", { sendId: "1", draftId: "d", draft: sent })
  assert.deepEqual(readUnacceptedPrompt(storage, "person", "d"), sent)
  savePromptDraft(storage, "person", "d", since)
  assert.deepEqual(readUnacceptedPrompt(storage, "person", "d"), join(sent, since))
  savePromptDraft(storage, "person", "d", large)
  assert.deepEqual(readUnacceptedPrompt(storage, "person", "d"), { ...join(sent, large), attachments: large.attachments })
  releaseUnsentPrompt(storage, "person", "1")
  assert.deepEqual(readUnacceptedPrompt(storage, "person", "d"), large)
})

test("MP-08/09/10/11 draft state machine transition contract", () => {
  assert.equal(transitions.length, 11)
  const { storage } = memory()
  const id = promptDraftId({ kind: "agent", source: "window", agent: { kernelId: "k" as KernelId, sessionId: "r", agentId: "a" } })
  const draft = { text: "private", attachments: [file("private.txt", 4)] }
  assert.equal(savePromptDraft(storage, "person", id, draft).saved, true)
  assert.deepEqual(readPromptDraft(storage, "person", id), draft)
  assert.deepEqual(readPromptDraft(storage, "other", id), emptyPromptDraft)
  assert.deepEqual(readPromptDraft(storage, "person", "other"), emptyPromptDraft)
})

for (const failed of [false, true]) test(`MP-08/09/10/11 repeated oversized refusal survives reload${failed ? " and a failed replacement" : ""}`, () => {
  const m = memory(), a = { text: "T1", attachments: [file("A1")] }, b = { text: "T2", attachments: [file("A2")] }
  savePromptDraft(m.storage, "person", "target", a)
  holdUnsentPrompt(m.storage, "person", { sendId: "first", draftId: "target", draft: a })
  markUnsentPromptDispatched(m.storage, "person", "first")
  savePromptDraft(m.storage, "person", "target", b)
  refuseUnsentPrompt(m.storage, "person", "first")
  const combined = join(a, b)
  assert.equal(savePromptDraft(m.storage, "person", "target", combined, ["first"]).saved, false)
  const expected = all(m.values)
  m.fail(failed)
  const held = holdUnsentPrompt(m.storage, "person", { sendId: "retry", draftId: "target", draft: combined }, ["first"])
  assert.equal(held.saved, !failed)
  assert.deepEqual(sorted(all(m.values)), sorted(expected))
  m.fail(false)
  if (!held.saved) assert.equal(holdUnsentPrompt(m.storage, "person", { sendId: "retry", draftId: "target", draft: combined }, ["first"]).saved, true)
  markUnsentPromptDispatched(m.storage, "person", "retry")
  refuseUnsentPrompt(m.storage, "person", "retry")
  assert.equal(savePromptDraft(m.storage, "person", "target", combined, ["retry"]).saved, false)
  assert.ok(recoverUnsentPrompts(m.storage, "person").length > 0)
  assert.deepEqual(readPromptDraft(m.storage, "person", "target").attachments.map(file => file.filename), ["A1"])
  assert.deepEqual(sorted(all(m.values)), sorted(expected))
  savePromptDraft(m.storage, "person", "target", emptyPromptDraft)
  recoverUnsentPrompts(m.storage, "person")
  assert.deepEqual(readPromptDraft(m.storage, "person", "target").attachments.map(file => file.filename), ["A2"])
})

test("MP-08/09/10/11 recovery moves bytes at full quota and failed transitions keep their source", () => {
  const m = memory(), draft = { text: "T1", attachments: [file("A1")] }
  savePromptDraft(m.storage, "person", "target", draft)
  holdUnsentPrompt(m.storage, "person", { sendId: "s1", draftId: "target", draft })
  m.quota([...m.values.values()].reduce((sum, value) => sum + value.length, 0))
  assert.equal(markUnsentPromptDispatched(m.storage, "person", "s1").saved, true)
  assert.equal(refuseUnsentPrompt(m.storage, "person", "s1").saved, true)
  const before = [...m.values]
  m.fail(true)
  assert.equal(savePromptDraft(m.storage, "person", "target", draft, ["s1"]).saved, false)
  assert.equal(releaseUnsentPrompt(m.storage, "person", "s1").saved, false)
  recoverUnsentPrompts(m.storage, "person")
  assert.deepEqual([...m.values], before)
  m.fail(false)
  recoverUnsentPrompts(m.storage, "person")
  assert.deepEqual(readPromptDraft(m.storage, "person", "target"), draft)
  assert.equal(record(m.values).recovery.length, 0)
})

test("MP-08/09/10/11 an indivisible oversized attachment recovers without a capped draft save", () => {
  const values = new Map<string, string>()
  const storage: ClientStorage = { read: key => values.has(key.name) ? key.parse(values.get(key.name)!) : undefined, write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
  const attachment = file("large", 3_000_000), draft = { text: "T1", attachments: [attachment] }
  assert.equal(savePromptDraft(storage, "person", "target", draft).saved, false)
  assert.equal(holdUnsentPrompt(storage, "person", { sendId: "large", draftId: "target", draft }).saved, true)
  assert.deepEqual(recoverUnsentPrompts(storage, "person"), [])
  const recovered = readPromptDraft(storage, "person", "target")
  assert.ok(recovered.attachments[0]?.contents_base64 === attachment.contents_base64)
  assert.equal(recovered.text, "T1")
})

test("MP-08/09/10/11 a reload keeps uncertain admission editable without dispatching it", () => {
  const m = memory(), draft = { text: "T1", attachments: [] }
  holdUnsentPrompt(m.storage, "person", { sendId: "s1", draftId: "target", draft })
  markUnsentPromptDispatched(m.storage, "person", "s1")
  recoverUnsentPrompts(m.storage, "person")
  assert.deepEqual(readPromptDraft(m.storage, "person", "target"), draft)
})

test("MP-08/09/10/11 recovery leaves another person's destination and another target intact", () => {
  const m = memory()
  for (const id of ["target", "other"]) holdUnsentPrompt(m.storage, "person", { sendId: id, draftId: id, draft: { text: id, attachments: [] } })
  recoverUnsentPrompts(m.storage, "stranger")
  assert.equal(readPromptDraft(m.storage, "person", "target").text, "")
  recoverUnsentPrompts(m.storage, "person", new Set(["target", "other"]), "target")
  assert.equal(readPromptDraft(m.storage, "person", "target").text, "target")
  assert.equal(readPromptDraft(m.storage, "person", "other").text, "")
})

test("Row 3024 + Row 3036: external/large draft helpers classify stubs and pending-upload handles and track stored URLs", () => {
  const small = { filename: "small.txt", url: "chariox-terminal://prompt-attachment/1/small.txt", mime: "text/plain", contents_base64: "aGk=" }
  const big = { filename: "big.bin", url: "chariox-terminal://prompt-attachment/2/big.bin", mime: "application/octet-stream", contents_base64: "A".repeat(3_000_000) }
  const stub = { filename: "big.bin", url: big.url, mime: big.mime }
  const upload = { filename: "huge.bin", url: `${PROMPT_UPLOAD_ATTACHMENT_PREFIX}3/huge.bin`, mime: "application/octet-stream" }
  assert.equal(hasLargeDraftAttachments({ text: "small", attachments: [small] }), false)
  assert.equal(hasLargeDraftAttachments({ text: "big", attachments: [small, big] }), true)
  assert.equal(hasLargeDraftAttachments({ text: "upload", attachments: [upload] }), true)
  assert.equal(isExternalDraftAttachment(small), false)
  assert.equal(isExternalDraftAttachment(stub), true)
  assert.equal(isExternalDraftAttachment(upload), true)
  const stored: PromptDraft = { text: "check this", attachments: [small, stub, upload] }
  assert.deepEqual(withoutExternalDraftAttachments(stored).attachments.map(a => a.url), [small.url])

  const m = memory()
  assert.equal(savePromptDraft(m.storage, "person", "d1", stored).saved, true)
  assert.deepEqual(storedDraftAttachmentUrls(m.storage, "person", "d1"), [small.url, stub.url, upload.url])
  assert.equal(holdUnsentPrompt(m.storage, "person", { sendId: "s1", draftId: "d1", draft: stored }).saved, true)
  assert.deepEqual(storedDraftDestinations(m.storage, "person"), ["d1"])
  assert.deepEqual(storedDraftAttachmentUrls(m.storage, "person", "d1"), [small.url, stub.url, upload.url])
})

for (let seed = 1; seed <= 24; seed++) test(`MP-08/09/10/11 storage state machine seed ${seed}`, () => {
  const m = memory()
  let random = seed, sequence = 0, visible = emptyPromptDraft
  const restored = new Set<string>(), trace: string[] = []
  const attachments = new Map<string, ReturnType<typeof file>>()
  const rng = (n: number) => { random = (Math.imul(random, 1664525) + 1013904223) >>> 0; return random % n }
  m.randomFailure(() => rng(7) === 0)
  const persist = () => {
    const before = record(m.values)
    const result = savePromptDraft(m.storage, "person", "target", visible, [...restored])
    if (result.saved) restored.clear()
    return { result, before }
  }
  for (let step = 0; step < 80; step++) {
    const before = record(m.values), op = rng(11), failing = op === 9 || rng(5) === 0
    let expected = all(m.values)
    m.fail(failing)
    m.quota(rng(4) === 0 ? 3_800_000 : 7_000_000)
    trace.push(`${transitions[op]![0]}${failing ? "!" : ""}`)
    if (op === 2 || op === 5) {
      const sendId = `send-${++sequence}`
      const result = holdUnsentPrompt(m.storage, "person", { sendId, draftId: "target", draft: visible }, [...restored])
      if (result.saved) {
        expected = tokens([...before.recovery.filter(part => !restored.has(part.sendId)).map(part => part.draft), visible])
        visible = emptyPromptDraft
        restored.clear()
      }
    } else if (op === 0 || op === 1 || op === 6 || op === 7 || op === 9) {
      if (op === 1) {
        const added = file(`A${++sequence}`, rng(3) === 0 ? 1_500_000 : 40)
        attachments.set(added.filename, added)
        visible = { ...visible, attachments: [...visible.attachments, added] }
      } else visible = op === 6 || op === 0 || op === 9 ? { ...visible, text: `T${++sequence}` } : emptyPromptDraft
      const replaced = new Set(restored), { result } = persist()
      if (result.saved) expected = tokens([visible, ...before.recovery.filter(part => !replaced.has(part.sendId)).map(part => part.draft)])
    } else if (op === 3 || op === 4 || op === 10) {
      const part = before.recovery[rng(Math.max(1, before.recovery.length))]
      if (part) {
        if (op === 3) {
          if (releaseUnsentPrompt(m.storage, "person", part.sendId).saved) expected = tokens([before.draft, ...before.recovery.filter(value => value.sendId !== part.sendId).map(part => part.draft)])
        } else if (op === 10) markUnsentPromptDispatched(m.storage, "person", part.sendId)
        else {
          refuseUnsentPrompt(m.storage, "person", part.sendId)
          const sent = join(...before.recovery.filter(value => value.sendId === part.sendId).map(part => part.draft))
          visible = join(sent, visible)
          restored.add(part.sendId)
          const replaced = new Set(restored), { result } = persist()
          if (result.saved) expected = tokens([visible, ...before.recovery.filter(part => !replaced.has(part.sendId)).map(part => part.draft)])
        }
      }
    } else {
      recoverUnsentPrompts(m.storage, "person")
      visible = readPromptDraft(m.storage, "person", "target")
      restored.clear()
    }
    assert.deepEqual(sorted(all(m.values)), sorted(expected), `durable bytes: seed ${seed} step ${step}: ${trace.join(",")}`)
    const stored = record(m.values)
    for (const part of stored.recovery) assert.ok(bytes(part.draft) <= limit, `recovery part cap: seed ${seed} step ${step}`)
    for (const attachment of [stored.draft, ...stored.recovery.map(part => part.draft)].flatMap(draft => draft.attachments)) {
      const original = attachments.get(attachment.filename!)
      assert.ok(original && original.contents_base64 === attachment.contents_base64 && original.url === attachment.url && original.mime === attachment.mime, `attachment bytes: seed ${seed} step ${step}`)
    }
    const clone = memory(new Map(m.values)), reachable: PromptDraft[] = []
    for (let n = 0; n < 100; n++) {
      const pending = recoverUnsentPrompts(clone.storage, "person")
      const draft = readPromptDraft(clone.storage, "person", "target")
      assert.ok(bytes(draft) <= limit, `composer cap: seed ${seed} step ${step}`)
      reachable.push(draft)
      savePromptDraft(clone.storage, "person", "target", emptyPromptDraft)
      if (!pending.length) break
    }
    assert.deepEqual(sorted(tokens(reachable)), sorted(expected), `reload reachability: seed ${seed} step ${step}: ${trace.join(",")}`)
  }
})
