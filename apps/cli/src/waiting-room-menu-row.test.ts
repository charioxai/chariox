import assert from "node:assert/strict"
import test from "node:test"

import { formatWaitingRoomMenuRow as formatMenuRow } from "./waiting-room-menu-row.js"
import type { WaitingRoomRow as RoomListRow } from "./waiting-room-types.js"

test("formatMenuRow bounds long room list rows at 80 columns", () => {
  const row = roomListRow({
    title: "* session-working (frontend)",
    columns: [
      "Working",
      "home-kernel@home-machine",
      "managed",
      "1 working, 1 active prompt, 2 queued prompts",
      "run /kernel remote-runtime; identify the affected remote/slice agent and worker before sending prompts to that agent",
      "2026-01-02 10:00 UTC",
      "2026-01-01 09:00 UTC",
    ],
  })

  const rendered = formatMenuRow(row, 80)

  assert.equal(rendered.length, 80)
  assert.equal(rendered.endsWith("..."), true)
  assert.match(rendered, /^>   \* session-working/)
})

test("formatMenuRow preserves wider room list rows", () => {
  const row = roomListRow({
    title: "session-done",
    columns: [
      "Done",
      "local",
      "off",
      "-",
      "open session",
      "2026-01-02 10:00 UTC",
      "2026-01-01 09:00 UTC",
    ],
  })

  const rendered = formatMenuRow(row, 220)

  assert.equal(rendered.includes("open session"), true)
  assert.equal(rendered.endsWith("..."), false)
  assert.equal(rendered.length < 220, true)
})

function roomListRow(overrides: Partial<RoomListRow> = {}): RoomListRow {
  return {
    id: "session:session-1",
    title: "session-1",
    value: "Active",
    titleWidth: 32,
    indent: 1,
    focused: true,
    selectable: true,
    scrollbar: "",
    ...overrides,
  }
}

test("MP-08/MP-10 long terminal identifiers cannot push cold loading or ready values off screen", () => {
  for (const width of [80, 140]) {
    for (const value of ["loading...", "wrflash ready"]) {
      const rendered = formatMenuRow(roomListRow({
        title: "Kernel", titleWidth: 180, value,
      }), width)
      assert.match(rendered, new RegExp(value.replaceAll(".", "\\.")))
    }
    const terminal = formatMenuRow(roomListRow({
      title: "kernel-client:" + "a".repeat(128), titleWidth: 180, value: "CLI",
    }), width)
    assert.match(terminal, /\.\.\. +CLI/)
  }
})
