import assert from "node:assert/strict"
import test from "node:test"

import {
  collectCommandNodes,
  findDeepestScope,
  mapNodeToItem,
  mapRootGroup,
  type CommandNode,
} from "./command-center-tree-projection.js"

const tree: CommandNode[] = [{
  id: "root",
  label: "/root",
  description: "Root commands",
  value: "/root ",
  children: [{
    id: "child",
    label: "child",
    description: "Child command",
    value: "/root child ",
    children: [{
      id: "leaf",
      label: "leaf",
      description: "Leaf command",
      value: "/root child leaf",
    }],
  }],
}]

test("command tree projection maps groups with descendant aliases", () => {
  const item = mapRootGroup(tree[0]!)

  assert.equal(item.kind, "group")
  assert.equal(item.description, "Root commands (1)")
  assert.equal(item.searchAliases?.includes("/root child"), true)
  assert.equal(item.searchAliases?.includes("Leaf command"), true)
})

test("command tree projection finds deepest scopes and flattens nodes", () => {
  assert.equal(findDeepestScope("/root child value", tree)?.node.id, "child")
  assert.deepEqual(collectCommandNodes(tree).map((node) => node.id), ["root", "child", "leaf"])
  assert.equal(mapNodeToItem(tree[0]!).kind, "group")
  assert.equal(mapNodeToItem(tree[0]!.children![0]!.children![0]!).kind, "command")
})

test("command tree projection enforces scope word boundaries and deduplicates search aliases", () => {
  const tightTree: CommandNode[] = [{
    id: "agent",
    label: "/agent",
    description: "Agent commands",
    value: "/agent",
    searchAliases: ["agents", "spawn"],
    children: [{
      id: "spawn",
      label: "spawn",
      description: "Spawn agent",
      value: "/agent spawn",
      searchAliases: ["spawn"],
    }],
  }]

  assert.equal(findDeepestScope("/agents", tightTree), null)
  assert.equal(findDeepestScope("/agent spawn", tightTree)?.node.id, "agent")
  const item = mapRootGroup(tightTree[0]!)
  assert.equal(item.searchAliases?.filter((alias) => alias === "agents").length, 1)
  assert.equal(item.searchAliases?.filter((alias) => alias === "spawn").length, 1)
})
