// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"

type RoomSessionModule = typeof import("./room-session.js")
/** Each device runs its own copy of the client: its own module state, as a separate browser has. */
const device = (name: string) => import(new URL(`./room-session.js?device=${name}`, import.meta.url).href) as Promise<RoomSessionModule>

/** Opens the device's first Room window as a person would, and answers with the client id it attached under. */
async function openWindow(module: RoomSessionModule): Promise<string> {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let clientId: string | undefined
  link.answer = request => {
    if ("AttachSessionView" in request) {
      clientId = (request.AttachSessionView as { client_id: string }).client_id
      return { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", agents: [] } }), history: { SessionHistoryOutline: { agents: [] } } } }
    }
    if ("GetSessionState" in request) return recordedSessionStateReply({ session: { id: "r1", agents: [] } })
    return {}
  }
  const room = module.startRoomSession({ kernelId: link.kernelId, roomId: "r1", openKernelLink: () => link, acknowledge: async () => ({ acknowledged: true }) })
  for (let i = 0; i < 20 && clientId === undefined; i++) await Promise.resolve()
  await room.close()
  assert.ok(clientId, "the window attached to its Room")
  return clientId
}

test("two devices that open the same Room window in the same millisecond attach under different client ids", async t => {
  // The kernel replaces an attachment whose client id comes again, so a shared id would drop the other device's live window.
  t.mock.method(Date, "now", () => 1_796_317_005_476)
  const [phone, desk] = await Promise.all([device("phone"), device("desk")])
  assert.notEqual(phone, desk, "each device has its own client state")
  const ids = [await openWindow(phone), await openWindow(desk)]
  assert.notEqual(ids[0], ids[1])
  for (const id of ids) assert.match(id, /^room-window-/)
})

test("two windows on one device attach under different client ids", async () => {
  const module = await device("tablet")
  assert.notEqual(await openWindow(module), await openWindow(module))
})
