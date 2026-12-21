// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { localLaunchUrl } from "./local-launch.js"

test("Desktop accepts the machine's one-use loopback launch address and JSON ticket output", () => {
  const local = "http://127.0.0.1:41234/terminal?local_ui=1&machine=test#local_ui_ticket=fixture"
  assert.equal(localLaunchUrl(local + "\n").href, local)

  const fromJson = localLaunchUrl(JSON.stringify({
    url: "http://127.0.0.1:41234",
    ticket: "tok+1/2=3",
    kernel_id: "kernel-mac-1",
    port: 41234,
  }) + "\n")
  assert.equal(fromJson.origin, "http://127.0.0.1:41234")
  assert.equal(fromJson.pathname, "/terminal")
  assert.equal(fromJson.searchParams.get("local_ui"), "1")
  assert.equal(fromJson.searchParams.get("machine"), "kernel-mac-1")
  assert.equal(new URLSearchParams(fromJson.hash.slice(1)).get("local_ui_ticket"), "tok+1/2=3")

  for (const invalid of [
    local.replace("127.0.0.1", "example.org"), local.replace("127.0.0.1", "localhost"),
    local.replace(":41234", ""), local.replace("terminal", "other"), local.replace("http:", "https:"),
    local.split("#")[0]!, local.replace("#", "&"), local.replace("local_ui=1", "local_ui=0"),
    local.replace("127.0.0.1", "user@127.0.0.1"), "invalid",
    JSON.stringify({ url: "http://127.0.0.1:41234", ticket: "" }),
    JSON.stringify({ url: "https://example.org", ticket: "tok" }),
    JSON.stringify({ url: "http://127.0.0.1:41234" }),
    "{not-json",
  ]) assert.throws(() => localLaunchUrl(invalid), /Invalid local launch address/)
})
