// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserChildSpliceProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"

// Row 2007: a page opened on a computer brings its copy along in the same answer. That is the usual way a page opens, so its
// request must ask for the changed stretch of long lists too, not only the later mirror_subscribe.
async function inlineOpen(protocol: number) {
  const commands: any[] = []
  const client: UserAppKernelClient = { localDaemonProtocolVersion: protocol, async send<T>(request: any) {
    commands.push(request.KernelBrowser.command)
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", tabs: [{ tab_id: "tab-1", document_id: "doc", url: "https://example.com/", title: "x", loading: false }] } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.open("https://example.com")
  return commands.find(command => command.op === "open")?.mirror_subscribe
}

test("row 2007: opening a page asks for the changed stretch of long lists", async () => {
  assert.equal((await inlineOpen(browserChildSpliceProtocolVersion))?.child_splice, true)
})

test("row 2007: a kernel that would refuse the unknown field is not sent it", async () => {
  const before = await inlineOpen(browserChildSpliceProtocolVersion - 1)
  assert.equal(before?.layout_delta, true, "the page still opens with its copy")
  assert.equal(Object.hasOwn(before, "child_splice"), false)
})
