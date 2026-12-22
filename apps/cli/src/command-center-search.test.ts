import assert from "node:assert/strict"
import test from "node:test"

import { filterCommandCenterItems } from "./command-center-search.js"
import type { CommandCenterItem } from "./command-center-types.js"

test("command center search ranks direct matches before aliases and caps results", () => {
  const rankedItems: CommandCenterItem[] = [
    commandItem("alias", "Other alias", "/other", ["launch task"]),
    commandItem("direct", "Launch direct", "/launch"),
  ]
  const cappedItems = Array.from({ length: 25 }, (_, index) => commandItem(`bulk-${index}`, `Bulk ${index}`, `/bulk-${index}`))

  const rankedMatches = filterCommandCenterItems(rankedItems, "launch")
  const cappedMatches = filterCommandCenterItems(cappedItems, "bulk")

  assert.deepEqual(rankedMatches.map((item) => item.id), ["direct", "alias"])
  assert.equal(cappedMatches.length, 20)
})

test("command center search ranks the shorter of two equal matches first, whatever the catalog order", () => {
  const nested = commandItem("app-publisher-cancel", "cancel", "/app publisher cancel")
  const direct = commandItem("app-cancel", "cancel", "/app cancel ")

  assert.deepEqual(filterCommandCenterItems([nested, direct], "cancel").map((item) => item.id), ["app-cancel", "app-publisher-cancel"])
  assert.deepEqual(filterCommandCenterItems([direct, nested], "cancel").map((item) => item.id), ["app-cancel", "app-publisher-cancel"])
})

test("command center search normalizes uppercase and padded queries and preserves all items for whitespace queries", () => {
  const items: CommandCenterItem[] = [
    commandItem("direct", "Launch direct", "/launch"),
    commandItem("other", "Other", "/other"),
  ]

  assert.deepEqual(filterCommandCenterItems(items, "  LAUNCH ").map((item) => item.id), ["direct"])
  assert.deepEqual(filterCommandCenterItems(items, "   ").map((item) => item.id), ["direct", "other"])
})

function commandItem(id: string, label: string, value: string, searchAliases: string[] = []): CommandCenterItem {
  return {
    id,
    label,
    description: `${label} description`,
    kind: "command",
    value,
    searchAliases,
  }
}
