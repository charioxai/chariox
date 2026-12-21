import assert from "node:assert/strict"
import test from "node:test"
import { runAccountsCopyRequest, runAccountsOffersRequest } from "./accounts-command.js"

test("accounts-command filters malformed offer/peer entries and rejects prototype-inherited copy responses", async () => {
  const offersRes = await runAccountsOffersRequest(async () => ({
    ProviderAccountCopyOffers: {
      offers: [
        {},
        ["bad"],
        {
          source_kernel_id: "k-src",
          source_machine_id: "m-src",
          source_label: "Laptop",
          source_key_thumbprint: "thumb",
          target_kernel_id: "k-dst",
          provider: "codex",
          account_profile: "work",
          label: "work",
        },
      ],
      unavailable_peers: [
        { peer_label: "MissingMachineId", code: "offline", message: "down" },
        ["bad-peer"],
        { machine_id: "m-2", peer_label: "Peer2", code: "offline", message: "down" },
      ],
    },
  }))
  assert.equal(offersRes.offers.length, 1)
  assert.equal(offersRes.unavailable_peers?.length, 1)

  const parsed = {
    flags: new Map<string, string | true>([["--from", "Laptop"], ["--operation-id", "op-1"]]),
    repeated: new Map<string, string[]>(),
    positionals: ["codex", "work"],
  }
  await assert.rejects(
    runAccountsCopyRequest(parsed, async (req) => {
      if ("ListProviderAccountCopyOffers" in req) {
        return {
          ProviderAccountCopyOffers: {
            offers: [{
              source_kernel_id: "k-src",
              source_machine_id: "m-src",
              source_label: "Laptop",
              source_key_thumbprint: "thumb",
              target_kernel_id: "k-dst",
              provider: "codex",
              account_profile: "work",
              label: "work",
            }],
          },
        }
      }
      return Object.create({
        ProviderAccountCopied: {
          receipt: {
            operation_id: "op-1",
            provider: "codex",
            source_profile_id: "work",
            target_kernel_id: "k-dst",
            account_profile: "work",
          },
        },
      })
    }),
    /unexpected account copy response/,
  )
})
