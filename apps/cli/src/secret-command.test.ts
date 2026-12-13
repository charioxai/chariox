import assert from "node:assert/strict"
import test from "node:test"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { runSecretCommand } from "./secret-command.js"

test("row 623: secret list queries local and remote kernels via ListCredentials without exposing secrets", async () => {
  const sample = {
    credentials: [
      {
        id: "cred-1",
        description: "GitHub",
        source: { type: "vault", key: "cred-1" },
        allowed_hosts: ["https://github.com"],
        allowed_uses: ["browser"],
        injection: { kind: "browser" },
      },
      {
        id: "cred-2",
        description: "Example API",
        source: { type: "vault", key: "cred-2" },
        allowed_hosts: ["api.example.com"],
        allowed_uses: ["http"],
        injection: { kind: "header", name: "Authorization", value: "[REDACTED]" },
      },
    ],
  }
  const kernel = await startFakeKernel((socket, frame) => {
    if ("RelayStatus" in frame.request) {
      return replyWith(socket, frame, {
        response: { RelayStatus: { status: { daemon_id: "d", machine_id: "m", capabilities: ["kernel_gateway_v1"] } } },
      })
    }
    replyWith(socket, frame, { response: { CredentialsListed: sample } })
  })
  const out: string[] = []
  const origLog = console.log
  const origErr = console.error
  console.log = (...args: unknown[]) => { out.push(args.map(String).join(" ")) }
  console.error = () => {}
  try {
    process.exitCode = 0
    assert.equal(await runSecretCommand(["secret", "list", "--socket", kernel.path]), true)
    assert.equal(process.exitCode, 0)
    assert.deepEqual(JSON.parse(out.at(-1)!), sample)

    assert.equal(await runSecretCommand(["secret", "list", "--kernel", "worker-1", "--socket", kernel.path]), true)
    assert.equal(process.exitCode, 0)
    assert.deepEqual(JSON.parse(out.at(-1)!), sample)
  } finally {
    console.log = origLog
    console.error = origErr
    process.exitCode = 0
    await kernel.close()
  }
  const listCalls = kernel.frames.filter(frame => "ListCredentials" in frame.request)
  assert.equal(listCalls.length, 2)
  assert.equal(listCalls[0]?.kernel, undefined)
  assert.equal(listCalls[1]?.kernel, "worker-1")
})
