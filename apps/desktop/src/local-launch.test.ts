// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { localLaunchUrl } from "./local-launch.js"

test("Desktop accepts the machine's one-use loopback launch address", () => {
  const local = "http://127.0.0.1:41234/terminal?local_ui=1&machine=test#local_ui_ticket=fixture"
  assert.equal(localLaunchUrl(local + "\n").href, local)
  for (const invalid of [
    local.replace("127.0.0.1", "example.org"), local.replace("127.0.0.1", "localhost"),
    local.replace(":41234", ""), local.replace("terminal", "other"), local.replace("http:", "https:"),
    local.split("#")[0]!, local.replace("#", "&"), local.replace("local_ui=1", "local_ui=0"),
    local.replace("127.0.0.1", "user@127.0.0.1"), "invalid",
  ]) assert.throws(() => localLaunchUrl(invalid), /Invalid local launch address/)
})
