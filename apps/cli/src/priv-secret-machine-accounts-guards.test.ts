import assert from "node:assert/strict"
import test from "node:test"
import { parseArguments } from "./agent-command-table.js"
import { runAccountsCopyRequest } from "./accounts-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { runInteractionCommand } from "./interaction-command.js"
import { runMachineCommand } from "./machine-command.js"
import { parsePrivilegedRun } from "./privileged-command.js"
import { runSecretCommand } from "./secret-command.js"

test("parsePrivilegedRun rejects non-decimal timeout and blank --machine", () => {
  for (const args of [
    ["--entry", "sudo", "--timeout", "0x10", "--", "id"],
    ["--entry", "sudo", "--timeout", "1e2", "--", "id"],
    ["--entry", "sudo", "--machine", "   ", "--", "id"],
  ]) {
    assert.throws(() => parsePrivilegedRun(args), /--timeout|--machine/, args.join(" "))
  }
})

test("secret command rejects blank ids/hosts and malformed kernel responses", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, { response: { Unexpected: {} } }))
  const prevErr = process.stderr.write
  const prevExit = process.exitCode
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    await runSecretCommand(["secret", "request", "   ", "--label", "API", "--host", "api.example.com"])
    assert.equal(process.exitCode, 2)

    process.exitCode = undefined
    await runSecretCommand(["secret", "request", "cred-1", "--label", "API", "--host", "   "])
    assert.equal(process.exitCode, 2)

    process.exitCode = undefined
    err = ""
    await runSecretCommand(["secret", "list", "--socket", kernel.path])
    assert.equal(process.exitCode, 1)
    assert.match(err, /CredentialsListed/)
  } finally {
    process.stderr.write = prevErr
    process.exitCode = prevExit
    await kernel.close()
  }
})

test("interaction and machine commands reject blank args, non-decimal --machines, and malformed responses", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, { response: { Unexpected: {} } }))
  const prevErr = process.stderr.write
  const prevExit = process.exitCode
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    await runInteractionCommand(["interaction", "answer", "   ", "allow"])
    assert.equal(process.exitCode, 2)

    process.exitCode = undefined
    err = ""
    await runInteractionCommand(["interaction", "list", "--socket", kernel.path])
    assert.equal(process.exitCode, 1)
    assert.match(err, /OwnerInteractionsListed/)

    for (const argv of [
      ["machine", "limits", "--machines", "0x10"],
      ["machine", "limits", "--machines", "1e2"],
      ["machine", "acquire", "   "],
      ["machine", "release", "   "],
    ]) {
      process.exitCode = undefined
      await runMachineCommand(argv)
      assert.equal(process.exitCode, 2, argv.join(" "))
    }

    process.exitCode = undefined
    err = ""
    await runMachineCommand(["machine", "options", "--socket", kernel.path])
    assert.equal(process.exitCode, 1)
    assert.match(err, /MachineAcquisition/)
  } finally {
    process.stderr.write = prevErr
    process.exitCode = prevExit
    await kernel.close()
  }
})

test("runAccountsCopyRequest rejects prototype-inherited copy variants and receipts", async () => {
  const offer = {
    source_kernel_id: "k-src",
    source_machine_id: "m-src",
    source_label: "src",
    source_key_thumbprint: "tp-1",
    target_kernel_id: "k-dst",
    provider: "codex",
    account_profile: "default",
    label: "default",
  }
  const parsed = parseArguments("accounts copy", ["codex", "default", "--from", "k-src", "--operation-id", "op-1"])
  const inheritedCopied = Object.create({
    ProviderAccountCopied: {
      receipt: {
        operation_id: "op-1",
        provider: "codex",
        source_profile_id: "default",
        target_kernel_id: "k-dst",
        account_profile: "default",
      },
    },
  })
  await assert.rejects(
    runAccountsCopyRequest(parsed, async (body) => {
      if ("ListProviderAccountCopyOffers" in body) return { ProviderAccountCopyOffers: { offers: [offer] } }
      return inheritedCopied
    }),
    /unexpected account copy response/,
  )
})
