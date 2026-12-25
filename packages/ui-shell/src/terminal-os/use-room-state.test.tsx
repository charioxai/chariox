// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type RoomSession } from "@chariox/terminal-domain"
import { useRoomState } from "./use-room-state.js"

type Session = Pick<RoomSession, "state">
const roomNamed = (title: string) => ({ state: createStore({ title }) }) as unknown as Session
const rename = (room: Session, title: string) => room.state.update(state => ({ ...state, title }))

/** A Room's title on screen, and every title that was drawn. `during` runs in the middle of a drawing, as an event of the kernel can. */
async function show(t: TestContext, first: Session) {
  const drawn: string[] = [], during: Array<() => void> = []
  function Title({ room }: { readonly room: Session }) {
    const { title } = useRoomState(room)
    drawn.push(title)
    during.shift()?.()
    return <h1>{title}</h1>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Title room={first} />))
  return { drawn, during, text: () => host.textContent, room: (room: Session) => act(async () => root.render(<Title room={room} />)) }
}

test("changes of a Room that come together are drawn once, with the last of them", async t => {
  const room = roomNamed("one"), page = await show(t, room)
  await act(async () => { for (const title of ["two", "three", "four"]) rename(room, title) })
  assert.equal(page.text(), "four")
  assert.ok(!page.drawn.includes("three"), `drawn: ${page.drawn}`)
})

test("a Room that changes during every drawing is still drawn, and ends with its last state", async t => {
  const room = roomNamed("0"), page = await show(t, room)
  for (let change = 2; change <= 6; change++) page.during.push(() => rename(room, String(change)))
  await act(async () => rename(room, "1"))
  assert.equal(page.text(), "6")
  assert.ok(new Set(page.drawn).size > 3, `each drawing is finished before the next begins: ${page.drawn}`)
})

test("another Room is drawn at once, and the one before it no longer counts", async t => {
  const first = roomNamed("first"), second = roomNamed("second"), page = await show(t, first)
  page.drawn.length = 0
  await page.room(second)
  assert.equal(page.text(), "second")
  assert.ok(!page.drawn.includes("first"), "nothing of the Room before is drawn in the new one")
  await act(async () => rename(first, "first again"))
  assert.equal(page.text(), "second")
  await act(async () => rename(second, "second again"))
  assert.equal(page.text(), "second again")
})
