import assert from "node:assert/strict"
import test from "node:test"
import { parseArguments } from "./agent-command-table.js"
import {
  COPY_TIMEOUT_SECONDS,
  resolveCopyOffer,
  runAccountsCommand,
  runAccountsCopyRequest,
  runAccountsListRequest,
  runAccountsModeRequest,
  runAccountsOffersRequest,
  runAccountsRemoveRequest,
  runAccountsRenameRequest,
  runAccountsSetDefaultRequest,
  runAccountsUseOnRequest,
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

const OFFER_STUDIO_CODEX: ProviderAccountCopyOffer = {
  source_kernel_id: "kernel-studio",
  source_machine_id: "machine-studio",
  source_label: "Studio",
  source_key_thumbprint: "a".repeat(64),
  target_kernel_id: "kernel-worker",
  provider: "codex",
  account_profile: "personal",
  label: "Personal",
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

const STUDIO_SELF_OFFER_CLAUDE: ProviderAccountCopyOffer = {
  ...OFFER_STUDIO_CLAUDE,
  target_kernel_id: "kernel-studio",
}

test("Row 764: default accounts copy timeout covers the 450s kernel gateway deadline", () => {
  assert.ok(COPY_TIMEOUT_SECONDS >= 450, `expected COPY_TIMEOUT_SECONDS >= 450, got ${COPY_TIMEOUT_SECONDS}`)
})

test("Row 764: accounts list forwards provider filter and rejects unexpected responses", async () => {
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

  await assert.rejects(
    () => runAccountsListRequest(parseArguments("accounts list", []), async () => ({ Unexpected: {} })),
    /unexpected account list response/,
  )
})

test("Row 764: accounts offers excludes same-kernel self-offers", async () => {
  const result = await runAccountsOffersRequest(async body => {
    assert.deepEqual(body, { ListProviderAccountCopyOffers: {} })
    return { ProviderAccountCopyOffers: { offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE] } }
  })
  assert.deepEqual(result.offers, [OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE])
  assert.equal("unavailable_peers" in result, false)
})

test("Row 1312: accounts offers keeps good offers and reports unavailable peers by name", async () => {
  const unavailable = {
    machine_id: "machine-bad-lima",
    kernel_ids: ["kernel-bad-lima"],
    peer_label: "lima-phoneusb",
    code: "provider_account_copy_unavailable",
    message: "Could not check accounts on lima-phoneusb; reconnect lima-phoneusb and retry.",
  }
  const result = await runAccountsOffersRequest(async body => {
    assert.deepEqual(body, { ListProviderAccountCopyOffers: {} })
    return {
      ProviderAccountCopyOffers: {
        offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE],
        unavailable_peers: [unavailable],
      },
    }
  })
  assert.deepEqual(result.offers, [OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE])
  assert.deepEqual(result.unavailable_peers, [unavailable])
})

test("Row 1312: accounts copy --from surfaces unavailable or outdated peer error instead of not_found", async () => {
  const unavailable = {
    machine_id: "machine-bad-lima",
    kernel_ids: ["kernel-bad-lima"],
    peer_label: "lima-phoneusb",
    code: "provider_account_copy_unavailable",
    message: "Could not check accounts on lima-phoneusb; reconnect lima-phoneusb and retry.",
  }
  const outdated = {
    machine_id: "machine-old-mac",
    kernel_ids: ["kernel-old-mac"],
    peer_label: "old-mac",
    code: "provider_account_copy_unsupported",
    message: "old-mac is running older protocol 1022 and cannot share provider logins until updated.",
  }
  const send = async (body: Record<string, unknown>) => {
    assert.deepEqual(body, { ListProviderAccountCopyOffers: {} })
    return {
      ProviderAccountCopyOffers: {
        offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE],
        unavailable_peers: [unavailable, outdated],
      },
    }
  }

  for (const from of ["lima-phoneusb", "LIMA-PHONEUSB", "kernel-bad-lima", "machine-bad-lima"]) {
    await assert.rejects(
      () => runAccountsCopyRequest(parseArguments("accounts copy", ["--from", from, "claude", "work"]), send),
      (error: unknown) => {
        assert.equal((error as { code?: string }).code, "provider_account_copy_unavailable")
        assert.match((error as Error).message, /lima-phoneusb/)
        return true
      },
    )
  }

  await assert.rejects(
    () => runAccountsCopyRequest(parseArguments("accounts copy", ["--from", "old-mac", "--replace", "claude", "work"]), send),
    (error: unknown) => {
      assert.equal((error as { code?: string }).code, "provider_account_copy_unsupported")
      assert.match((error as Error).message, /old-mac/)
      return true
    },
  )
})

test("Row 1834: accounts copy says the machine is not connected instead of not_found", async () => {
  const copy = (status: Record<string, unknown>, extra: string[] = []) =>
    runAccountsCopyRequest(
      parseArguments("accounts copy", ["--from", "studio", ...extra, "claude", "work"]),
      async body => {
        if ("ListProviderAccountCopyOffers" in body) return { ProviderAccountCopyOffers: { offers: [SELF_OFFER] } }
        if ("RelayStatus" in body) return { RelayStatus: { status: { daemon_id: "kernel-worker", ...status } } }
        throw new Error(`unexpected request: ${JSON.stringify(body)}`)
      },
      { resolveSourceSelfOffer: async () => null },
    )

  for (const extra of [[], ["--replace"], ["--operation-id", "op-1834"]]) {
    await assert.rejects(copy({ configured: true, connected: false }, extra), (error: unknown) => {
      assert.equal((error as { code?: string }).code, "provider_account_copy_unavailable")
      assert.match((error as Error).message, /not connected yet.*"studio"/)
      return true
    })
  }
  for (const status of [{ configured: true, connected: true }, { configured: false, connected: false }]) {
    await assert.rejects(copy(status), (error: unknown) => (error as { code?: string }).code === "not_found")
  }
})

test("Row 764: accounts copy resolves by source label or kernel ID and validates ProviderAccountCopied receipt", async () => {
  const sent: Record<string, unknown>[] = []
  const result = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "studio", "--replace", "--operation-id", "op-764", "claude", "work"]),
    async body => {
      sent.push(body)
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [SELF_OFFER, OFFER_STUDIO_CLAUDE, OFFER_LAPTOP_OPENCODE] } }
      }
      if ("CopyProviderAccountFromKernel" in body) {
        return {
          ProviderAccountCopied: {
            receipt: {
              operation_id: "op-764",
              provider: "claude",
              source_profile_id: "work",
              target_kernel_id: "kernel-worker",
              account_profile: "claude-copy-work-1",
            },
          },
        }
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
  assert.equal(result.status, "copied")
  assert.equal(result.source_kernel_id, "kernel-studio")
  assert.equal(result.target_kernel_id, "kernel-worker")
  assert.equal(result.account_profile, "claude-copy-work-1")
  assert.equal(result.source_profile_id, "work")
  assert.equal(result.operation_id, "op-764")
})

test("Row 764: accounts copy --replace succeeds when ListProviderAccountCopyOffers filtered out the already-installed copy", async () => {
  // Case A: target still lists another uninstalled offer from the same source kernel.
  const sentA: Record<string, unknown>[] = []
  const resA = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "Studio", "--replace", "--operation-id", "op-rep-a", "claude", "work"]),
    async body => {
      sentA.push(body)
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [OFFER_STUDIO_CODEX, OFFER_LAPTOP_OPENCODE] } }
      }
      if ("CopyProviderAccountFromKernel" in body) {
        return {
          ProviderAccountCopied: {
            receipt: {
              operation_id: "op-rep-a",
              provider: "claude",
              source_profile_id: "work",
              target_kernel_id: "kernel-worker",
              account_profile: "claude-copy-work-1",
            },
          },
        }
      }
      throw new Error(`unexpected request: ${JSON.stringify(body)}`)
    },
  )
  assert.equal(resA.status, "copied")
  assert.deepEqual(sentA[1], {
    CopyProviderAccountFromKernel: {
      provider: "claude",
      account_profile: "work",
      source_kernel_id: "kernel-studio",
      source_key_thumbprint: "a".repeat(64),
      operation_id: "op-rep-a",
      replace: true,
    },
  })

  // Case B: target filtered out ALL offers from Studio; fallback queries source kernel self-offers.
  const sentB: Record<string, unknown>[] = []
  const resB = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "Studio", "--operation-id", "op-replay-b", "claude", "work"]),
    async body => {
      sentB.push(body)
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [OFFER_LAPTOP_OPENCODE] } }
      }
      if ("RelayStatus" in body) {
        return { RelayStatus: { status: { daemon_id: "kernel-worker" } } }
      }
      if ("CopyProviderAccountFromKernel" in body) {
        return {
          ProviderAccountCopied: {
            receipt: {
              operation_id: "op-replay-b",
              provider: "claude",
              source_profile_id: "work",
              target_kernel_id: "kernel-worker",
              account_profile: "claude-copy-work-1",
            },
          },
        }
      }
      throw new Error(`unexpected request: ${JSON.stringify(body)}`)
    },
    {
      resolveSourceSelfOffer: async (from, provider, profile) => {
        assert.equal(from, "Studio")
        assert.equal(provider, "claude")
        assert.equal(profile, "work")
        return STUDIO_SELF_OFFER_CLAUDE
      },
    },
  )
  assert.equal(resB.status, "copied")
  assert.deepEqual(sentB[2], {
    CopyProviderAccountFromKernel: {
      provider: "claude",
      account_profile: "work",
      source_kernel_id: "kernel-studio",
      source_key_thumbprint: "a".repeat(64),
      operation_id: "op-replay-b",
      replace: false,
    },
  })
})

test("Row 764: accounts copy reports ProviderAccountCopyWaiting distinctly and rejects mismatched receipts/waits", async () => {
  const wait = {
    operation_id: "op-wait-1",
    source_kernel_id: "kernel-studio",
    target_kernel_id: "kernel-worker",
    target_label: "Worker",
    expires_at_ms: 1_900_000_000_000,
  }
  const waiting = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "studio", "--operation-id", "op-wait-1", "claude", "work"]),
    async body => {
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [OFFER_STUDIO_CLAUDE] } }
      }
      return { ProviderAccountCopyWaiting: { wait } }
    },
  )
  assert.equal(waiting.status, "waiting_for_unlock")
  assert.equal("copied" in waiting, false)
  assert.deepEqual(waiting.wait, wait)
  assert.match(waiting.message, /unlock the Vault on Worker/i)

  // A newer target kernel may say more about the wait: the binding decides, not the field list.
  const newer = await runAccountsCopyRequest(
    parseArguments("accounts copy", ["--from", "studio", "--operation-id", "op-wait-1", "claude", "work"]),
    async body => {
      if ("ListProviderAccountCopyOffers" in body) {
        return { ProviderAccountCopyOffers: { offers: [OFFER_STUDIO_CLAUDE] } }
      }
      return { ProviderAccountCopyWaiting: { wait: { ...wait, unlock_hint: "Open the Vault on Worker" } } }
    },
  )
  assert.equal(newer.status, "waiting_for_unlock")

  // Mismatched wait binding must be rejected.
  await assert.rejects(
    () => runAccountsCopyRequest(
      parseArguments("accounts copy", ["--from", "studio", "--operation-id", "op-wait-1", "claude", "work"]),
      async body => {
        if ("ListProviderAccountCopyOffers" in body) {
          return { ProviderAccountCopyOffers: { offers: [OFFER_STUDIO_CLAUDE] } }
        }
        return { ProviderAccountCopyWaiting: { wait: { ...wait, operation_id: "wrong-op" } } }
      },
    ),
    /did not confirm this login copy/,
  )

  // Mismatched receipt binding must be rejected.
  await assert.rejects(
    () => runAccountsCopyRequest(
      parseArguments("accounts copy", ["--from", "studio", "--operation-id", "op-bad", "claude", "work"]),
      async body => {
        if ("ListProviderAccountCopyOffers" in body) {
          return { ProviderAccountCopyOffers: { offers: [OFFER_STUDIO_CLAUDE] } }
        }
        return { ProviderAccountCopied: { receipt: { operation_id: "wrong", provider: "claude", source_profile_id: "work", target_kernel_id: "kernel-worker", account_profile: "x" } } }
      },
    ),
    /did not confirm this login copy/,
  )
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

test("Row 3288: accounts rename defaults everywhere=true and honors --this-machine", async () => {
  const sent: Record<string, unknown>[] = []
  const send = async (body: Record<string, unknown>) => {
    sent.push(body)
    return {
      ProviderAccountProfile: {
        profile: { provider: "claude", profile_id: "claude1", label: "Work" },
      },
    }
  }
  const everywhereResult = await runAccountsRenameRequest(
    parseArguments("accounts rename", ["claude", "claude1", "Work"]),
    send,
  )
  assert.equal(everywhereResult.everywhere, true)
  assert.deepEqual(sent[0], {
    RenameProviderAccountProfile: {
      provider: "claude",
      account_profile: "claude1",
      label: "Work",
      everywhere: true,
    },
  })

  const localResult = await runAccountsRenameRequest(
    parseArguments("accounts rename", ["--this-machine", "claude", "claude1", "LocalOnly"]),
    send,
  )
  assert.equal(localResult.everywhere, false)
  assert.deepEqual(sent[1], {
    RenameProviderAccountProfile: {
      provider: "claude",
      account_profile: "claude1",
      label: "LocalOnly",
      everywhere: false,
    },
  })
})

test("Row 3288: accounts set-default, remove, and use-on send direct owner requests", async () => {
  const sent: Record<string, unknown>[] = []
  await runAccountsSetDefaultRequest(
    parseArguments("accounts set-default", ["claude", "claude1"]),
    async body => {
      sent.push(body)
      return { ProviderAccountProfile: { profile: { provider: "claude", profile_id: "claude1", is_default: true } } }
    },
  )
  assert.deepEqual(sent[0], {
    SetDefaultProviderAccountProfile: { provider: "claude", account_profile: "claude1" },
  })

  await runAccountsRemoveRequest(
    parseArguments("accounts remove", ["antigravity", "antigravity1"]),
    async body => {
      sent.push(body)
      return { ProviderAccountProfileRemoved: { profile: { provider: "antigravity", profile_id: "antigravity1" } } }
    },
  )
  assert.deepEqual(sent[1], {
    RemoveProviderAccountProfile: { provider: "antigravity", account_profile: "antigravity1" },
  })

  const useOn = await runAccountsUseOnRequest(
    parseArguments("accounts use-on", ["--to", "Laptop", "claude", "claude1"]),
    async body => {
      sent.push(body)
      if ("ListGatewayKernels" in body) {
        return {
          GatewayKernelsListed: {
            kernels: [{ kernel_id: "kernel-laptop", label: "Laptop", key_thumbprint: "b".repeat(64) }],
          },
        }
      }
      return {
        ProviderAccountCopied: {
          receipt: {
            operation_id: "op-3288",
            provider: "claude",
            source_profile_id: "claude1",
            target_kernel_id: "kernel-laptop",
            account_profile: "copy-1234",
          },
        },
      }
    },
    { generateOperationId: () => "op-3288" },
  )
  assert.equal(useOn.status, "ready")
  assert.deepEqual(sent[3], {
    CopyProviderAccountToKernel: {
      provider: "claude",
      account_profile: "claude1",
      operation_id: "op-3288",
      target_kernel_id: "kernel-laptop",
      target_key_thumbprint: "b".repeat(64),
      replace: false,
    },
  })

  // Real ListGatewayKernels wire shape carries no key_thumbprint / public_key_thumbprint;
  // accounts use-on still succeeds and lets the kernel resolve the enrolled peer's key thumbprint.
  const sentNoThumb: unknown[] = []
  const useOnRealShape = await runAccountsUseOnRequest(
    parseArguments("accounts use-on", ["--to", "Laptop", "claude", "claude1"]),
    async body => {
      sentNoThumb.push(body)
      if ("ListGatewayKernels" in body) {
        return {
          GatewayKernelsListed: {
            kernels: [{
              name: "Laptop",
              kernel_id: "kernel-laptop",
              label: "Laptop",
              machine_id: "machine-laptop",
              status: "online",
              last_seen_ms: 1,
              gateway_ready: true,
              via: "relay",
            }],
          },
        }
      }
      return {
        ProviderAccountCopied: {
          receipt: {
            operation_id: "op-3288-real",
            provider: "claude",
            source_profile_id: "claude1",
            target_kernel_id: "kernel-laptop",
            account_profile: "copy-5678",
          },
        },
      }
    },
    { generateOperationId: () => "op-3288-real" },
  )
  assert.equal(useOnRealShape.status, "ready")
  assert.deepEqual(sentNoThumb[1], {
    CopyProviderAccountToKernel: {
      provider: "claude",
      account_profile: "claude1",
      operation_id: "op-3288-real",
      target_kernel_id: "kernel-laptop",
      target_key_thumbprint: "",
      replace: false,
    },
  })
})

test("Row 3419: accounts mode sends SetProviderAccountClaudeMode with standard/interactive and rejects internal jargon", async () => {
  const sent: Record<string, unknown>[] = []
  const interactive = await runAccountsModeRequest(
    parseArguments("accounts mode", ["claude1", "interactive"]),
    async body => {
      sent.push(body)
      return {
        ProviderAccountProfile: {
          profile: {
            provider: "claude",
            profile_id: "claude1",
            label: "Claude 1",
            claude_mode: "interactive",
          },
        },
      }
    },
  )
  assert.deepEqual(sent[0], {
    SetProviderAccountClaudeMode: {
      provider: "claude",
      account_profile: "claude1",
      claude_mode: "interactive",
      everywhere: true,
    },
  })
  assert.equal((interactive as { profile?: { claude_mode?: string } }).profile?.claude_mode, "interactive")

  await runAccountsModeRequest(
    parseArguments("accounts mode", ["claude1", "standard", "--this-machine"]),
    async body => {
      sent.push(body)
      return {
        ProviderAccountProfile: {
          profile: {
            provider: "claude",
            profile_id: "claude1",
            label: "Claude 1",
            claude_mode: "standard",
          },
        },
      }
    },
  )
  assert.deepEqual(sent[1], {
    SetProviderAccountClaudeMode: {
      provider: "claude",
      account_profile: "claude1",
      claude_mode: "standard",
      everywhere: false,
    },
  })

  for (const invalid of ["headless", "-p", "claude-headless", "claude-p"]) {
    await assert.rejects(
      () => runAccountsModeRequest(parseArguments("accounts mode", ["claude1", invalid]), async () => ({})),
      (error: unknown) => {
        const message = (error as Error).message
        assert.match(message, /standard.*interactive/i)
        assert.doesNotMatch(message, /headless/i)
        assert.doesNotMatch(message, /(^|\s)-p(\s|$)/i)
        return true
      },
    )
  }
})
