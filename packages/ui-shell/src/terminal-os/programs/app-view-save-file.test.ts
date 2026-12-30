// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { createAppChromeBridge } from "./app-view-chrome-bridge.js"
import { createAppFileSaver, savedFileName } from "./app-view-save-file.js"

const pageWith = (isActive: boolean) => ({ defaultView: { navigator: { userActivation: { isActive } } } }) as unknown as Document
const base64 = (text: string) => Buffer.from(text).toString("base64")

test("a file keeps its name, without a path and without letters nobody sees", () => {
  assert.equal(savedFileName("Offer 2026 – Müller.pdf"), "Offer 2026 – Müller.pdf")
  assert.equal(savedFileName("../../etc/passwd"), "_.._etc_passwd")
  assert.equal(savedFileName("C:\\Windows\\a.txt"), "C__Windows_a.txt")
  assert.equal(savedFileName("invoice\u202Efdp.exe"), "invoicefdp.exe")
  assert.equal(savedFileName(".bashrc"), "bashrc")
  assert.equal(savedFileName(`${"a".repeat(400)}.pdf`), `${"a".repeat(196)}.pdf`)
  for (const name of ["", "  ", "..", "\u200B", 7, null]) assert.equal(savedFileName(name), null)
})

test("the person's click saves the file whole, under its name", async () => {
  const saved: [Blob, string][] = []
  const save = createAppFileSaver(pageWith(true), (blob, name) => saved.push([blob, name]))
  const { saveId } = save({ name: "offer.pdf" }) as { saveId: number }
  assert.deepEqual(save({ saveId, dataBase64: base64("first ") }), { received: 6 })
  assert.equal(saved.length, 0)
  assert.deepEqual(save({ saveId, dataBase64: base64("last"), final: true }), { saved: "offer.pdf" })
  assert.equal(await saved[0]![0].text(), "first last")
  assert.equal(saved[0]![1], "offer.pdf")
  assert.equal(saved[0]![0].type, "application/octet-stream", "no page in it is ever shown")
  assert.throws(() => save({ saveId, dataBase64: "", final: true }), { code: "SAVE_ENDED" }, "one click, one file")
})

test("without a click nothing is saved, and a new click ends the file before", () => {
  const saved: string[] = []
  assert.throws(() => createAppFileSaver(pageWith(false), (_, name) => saved.push(name))({ name: "a.txt" }), { code: "SAVE_NEEDS_CLICK" })
  const save = createAppFileSaver(pageWith(true), (_, name) => saved.push(name))
  const first = save({ name: "a.txt" }) as { saveId: number }
  const second = save({ name: "b.txt" }) as { saveId: number }
  assert.throws(() => save({ ...first, dataBase64: "", final: true }), { code: "SAVE_ENDED" })
  save({ ...second, dataBase64: "", final: true })
  assert.deepEqual(saved, ["b.txt"])
})

test("an App saves locally when onSaveFile is wired and falls back to the machine otherwise", async () => {
  const machine: string[] = []
  const call = async (method: string) => { machine.push(method); return {} }
  const chrome = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  assert.deepEqual(await createAppChromeBridge({ ...chrome, onSaveFile: () => ({ saveId: 1 }) }).wrapCall(call)("host.save_file", { name: "a" }), { saveId: 1 })
  assert.deepEqual(machine, [])
  await createAppChromeBridge(chrome).wrapCall(call)("host.save_file", { name: "a" })
  assert.deepEqual(machine, ["host.save_file"])
})

test("row 3134: trusted App view opens normal Vault unlock via host.open_vault", async () => {
  let unlocked = 0
  const call = async (method: string) => ({ method })
  const chrome = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  assert.deepEqual(await createAppChromeBridge({ ...chrome, onOpenVault: () => { unlocked += 1 } }).wrapCall(call)("host.open_vault", {}), { ok: true })
  assert.equal(unlocked, 1)
})
