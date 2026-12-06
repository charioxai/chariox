import assert from "node:assert/strict"
import test from "node:test"
import { parseArguments } from "./agent-command-table.js"
import {
  resolveCopyOffer,
  runAccountsCommand,
  runAccountsCopyRequest,
  runAccountsListRequest,
  runAccountsOffersRequest,
  type ProviderAccountCopyOffer,
} from "./accounts-command.js"

const OFFER_STUDIO_CLAUDE: ProviderAccountCopyOffer = {
  source_kernel_id: "kernel-studio",
  source_machine_id: "machine-studio",
  source_label: "Studio",
  source_key_thumbprint: "a".repeat(64),
  target_kernel_id: "kernel-worker",
  provider: "claude",
  account_profile: "work",
  label: "Work",
}

const OFFER_LAPTOP_OPENCODE: ProviderAccountCopyOffer = {
  source_kernel_id: "kernel-laptop",
  source_machine_id: "machine-laptop",
  source_label: "Laptop",
  source_key_thumbprint: "b".repeat(64),
  target_kernel_id: "kernel-worker",
  provider: "opencode",
  account_profile: "lanes-opencode-go",
  label: "OpenCode Go",
}

const SELF_OFFER: ProviderAccountCopyOffer = {
  ...OFFER_STUDIO_CLAUDE,
  source_kernel_id: "kernel-worker",
  target_kernel_id: "kernel-worker",
}

test("Row 764: accounts list forwards provider filter", async () => {
  const sent: Record<string, unknown>[] = []
  const result = await runAccountsListRequest(
    parseArguments("accounts list", ["--provider", "claude"]),
    async body => {
      sent.push(body)
      return { ProviderAccountProfilesListed: { profiles: [{ provider: "claude", profile_id: "work" }] } }
    },
  )
  assert.deepEqual(sent, [{ ListProviderAccountProfiles: { provider: "claude" } }])
  assert.deepEqual(result, { profiles: [{ provider: "claude", profile_id: "work" }] })
})

test("Row 764: accounts offers excludes same-kernel self-offers", async () => {
  const result = await runAccountsOffersRequest(async body => {
    assert.deepEqual(body, { ListProviderAccountCopyOffers: {} })
    return { ProviderAccountCopyOffers: { offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE] } }
  })
  assert.deepEqual(result.offers, [OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE])
})

test("Row 764: accounts copy resolves by source label or kernel ID and sends verified CopyProviderAccountFromKernel", async () => {
  const sent: Record<string, unknown>[] = []
  const result = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "studio", "--replace", "--operation-id", "op-764", "claude", "work"]),
    async body => {
      sent.push(body)
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE] } }
      }
      if ("CopyProviderAccountFromKernel" in body) {
        return { ProviderAccountCopied: { profile: { provider: "claude", profile_id: "work", auth_state: "authenticated" } } }
      }
      throw new Error(`unexpected request: ${JSON.stringify(body)}`)
    },
  )
  assert.deepEqual(sent, [
    { ListProviderAccountCopyOffers: {} },
    {
      CopyProviderAccountFromKernel: {
        provider: "claude",
        account_profile: "work",
        source_kernel_id: "kernel-studio",
        source_key_thumbprint: "a".repeat(64),
        operation_id: "op-764",
        replace: true,
      },
    },
  ])
  assert.equal(result.source_kernel_id, "kernel-studio")
  assert.equal(result.target_kernel_id, "kernel-worker")
  assert.equal(result.operation_id, "op-764")
})

test("Row 764: resolveCopyOffer refuses ambiguous source label and missing account cleanly", () => {
  const duplicateLabel: ProviderAccountCopyOffer = {
    ...OFFER_STUDIO_CLAUDE,
    source_kernel_id: "kernel-studio-2",
    source_key_thumbprint: "c".repeat(64),
  }
  assert.throws(
    () => resolveCopyOffer([OFFER_STUDIO_CLAUDE, duplicateLabel], "claude", "work", "Studio"),
    /multiple kernels match --from "Studio".*kernel-studio, kernel-studio-2/,
  )
  assert.deepEqual(
    resolveCopyOffer([OFFER_STUDIO_CLAUDE, duplicateLabel], "claude", "work", "kernel-studio-2"),
    duplicateLabel,
  )
  assert.throws(
    () => resolveCopyOffer([OFFER_LAPTOP_OPENCODE], "claude", "work", "Studio"),
    /not offered from "Studio".*opencode\/lanes-opencode-go from Laptop/,
  )
  assert.throws(
    () => resolveCopyOffer([], "claude", "work", "Studio"),
    /no copyable provider accounts are currently offered/,
  )
})

test("Row 764: invalid accounts copy arguments fail with usage before opening a socket", async () => {
  const errors: string[] = []
  const origWrite = process.stderr.write.bind(process.stderr)
  const prevExitCode = process.exitCode
  process.stderr.write = ((chunk: string | Uint8Array) => {
    errors.push(String(chunk))
    return true
  }) as typeof process.stderr.write
  try {
    const handled = await runAccountsCommand(["accounts", "copy", "--from", "   ", "--socket", "/nonexistent/chariox.sock", "claude", "work"])
    assert.equal(handled, true)
    assert.equal(process.exitCode, 2)
    assert.match(errors.join(""), /--from must not be empty/)
  } finally {
    process.stderr.write = origWrite
    process.exitCode = prevExitCode
  }
})
