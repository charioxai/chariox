import { readFileSync } from "node:fs"

import type { CommandNode } from "./command-center-tree-projection.js"

const catalogFragmentUrls = [
  "../../kernel/src/runtime/terminal_command_catalog/catalog/apps.json",
  "../../kernel/src/runtime/terminal_command_catalog/catalog/core.json",
  "../../kernel/src/runtime/terminal_command_catalog/catalog/extensions.json",
  "../../kernel/src/runtime/terminal_command_catalog/catalog/workflow.json",
  "../../kernel/src/runtime/terminal_command_catalog/catalog/workspace.json",
  "../../kernel/src/runtime/terminal_command_catalog/catalog/provider.json",
]

type RawNode = Omit<CommandNode, "searchAliases" | "children"> & { search_aliases?: string[]; children?: RawNode[] }

/** The catalog files use the kernel's own key names; the client maps search_aliases when it reads the kernel's reply. */
function clientNode({ search_aliases, children, ...node }: RawNode): CommandNode {
  return {
    ...node,
    ...(search_aliases?.length ? { searchAliases: search_aliases } : {}),
    ...(children ? { children: children.map(clientNode) } : {}),
  }
}

export function loadCommandCenterTestCatalog(): CommandNode[] {
  return catalogFragmentUrls.flatMap((path) => (
    JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8")) as RawNode[]
  ).map(clientNode))
}
