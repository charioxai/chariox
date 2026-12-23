// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// local observation only; symbols never enter relay JSON.
const receivedAt = Symbol.for("chariox.display.receivedAt")
const eventId = Symbol.for("chariox.display.eventId")
export function stampDisplayReceive(target: object, value: unknown, id?: unknown): void {
  if (typeof value === "number" && Number.isFinite(value)) {
    Object.defineProperty(target, receivedAt, { value, configurable: true, writable: true })
  }
  const resolvedId = id ?? (target as {event_id?: unknown}).event_id
  if (typeof resolvedId === "number" && Number.isFinite(resolvedId)) {
    Object.defineProperty(target, eventId, { value: resolvedId, configurable: true, writable: true })
  }
}
export function copyDisplayReceive(source: object, target: object): void {
  const rec = source as Record<symbol, unknown>
  stampDisplayReceive(target, rec[receivedAt], rec[eventId])
}
