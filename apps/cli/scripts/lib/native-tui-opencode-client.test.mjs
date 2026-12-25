import assert from "node:assert/strict"
import test from "node:test"

import { clientPassword } from "./native-tui-opencode-client.mjs"

const PROXY = "http://127.0.0.1:4100"

test("the password comes only from the client of this proxy", () => {
  const environment = "HOME=/tmp\0OPENCODE_PASSWORD=made-up\0"
  assert.equal(clientPassword(`opencode\0--server\0${PROXY}\0--session\0ses_1\0`, environment, PROXY), "made-up")
  assert.equal(clientPassword(`opencode\0--server\0${PROXY}1\0`, environment, PROXY), null)
  assert.equal(clientPassword(`tail\0${PROXY}\0`, environment, PROXY), null)
  assert.equal(clientPassword(`opencode\0--server\0${PROXY}\0`, "HOME=/tmp\0", PROXY), null)
})
