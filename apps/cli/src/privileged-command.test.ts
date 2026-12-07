import assert from "node:assert/strict"
import { test } from "node:test"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { parsePrivilegedRun, runPrivilegedCommand } from "./privileged-command.js"

test("privileged CLI preserves argv after -- without interpreting command flags", () => {
  assert.deepEqual(parsePrivilegedRun(["--entry", "machine password", "--timeout", "5", "--machine", "this", "--", "echo", "--entry", "literal", "a b", "$(true)"]), {
    request: { OwnerVault: { action: "run_privileged", id: "machine password", timeout_seconds: 5, machine: "this", argv: ["echo", "--entry", "literal", "a b", "$(true)"] } },
    options: { socket: undefined },
  })
})

test("privileged CLI refuses incomplete requests and secret-bearing options", () => {
  for (const args of [[], ["--entry", "x"], ["--entry", "x", "--"], ["--", "whoami"], ["--entry", " ", "--", "whoami"], ["--entry", "x", "--password", "never", "--", "whoami"], ...["0", "241", "NaN", "1.5"].map(value => ["--entry", "x", "--timeout", value, "--", "whoami"])]) {
    assert.throws(() => parsePrivilegedRun(args))
  }
})

test("privileged help needs no connection and unrelated commands are ignored", async t => {
  const output: unknown[][] = []
  t.mock.method(console, "log", (...args: unknown[]) => { output.push(args) })
  assert.equal(await runPrivilegedCommand(["privileged", "run", "--help"]), true)
  assert.match(String(output), /--entry/)
  assert.equal(await runPrivilegedCommand(["other"]), false)
})

test("privileged CLI forwards --machine and reports the kernel's cross-machine Vault and Room guidance", async t => {
  const message =
    "local transport `kernel access` failed: machine_unknown: this kernel (kernel-local-1) can run a privileged command only on its own machine using its own Vault; machine-remote-nelpx is not this machine. Privileged commands for machine-remote-nelpx use machine-remote-nelpx's Vault; run from a Room homed on machine-remote-nelpx."
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { error: { code: "local_transport_error", message, retryable: false } })
  })
  const stderr: string[] = []
  const previousExitCode = process.exitCode
  t.mock.method(process.stderr, "write", (chunk: string | Uint8Array) => {
    stderr.push(String(chunk))
    return true
  })
  try {
    process.exitCode = undefined
    assert.equal(
      await runPrivilegedCommand([
        "privileged", "run", "--entry", "sweepd-no-such-entry", "--machine", "machine-remote-nelpx",
        "--socket", kernel.path, "--", "true",
      ]),
      true,
    )
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{
      OwnerVault: {
        action: "run_privileged",
        id: "sweepd-no-such-entry",
        argv: ["true"],
        machine: "machine-remote-nelpx",
      },
    }])
    const parsed = JSON.parse(stderr.join("")) as { error: { code: string; message: string } }
    assert.equal(parsed.error.code, "local_transport_error")
    assert.match(parsed.error.message, /machine_unknown/)
    assert.match(parsed.error.message, /machine-remote-nelpx's Vault/)
    assert.match(parsed.error.message, /Room homed on machine-remote-nelpx/)
    assert.notEqual(process.exitCode, 0)
  } finally {
    process.exitCode = previousExitCode
    await kernel.close()
  }
})
