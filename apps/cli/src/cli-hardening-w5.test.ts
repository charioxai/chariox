import assert from "node:assert/strict"
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises"
import { createConnection } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import { cloudControlFetch } from "./cloud-control-auth.js"
import {
  defaultWorktreeDirectoryBase,
  prepareLocalGitWorktree,
} from "./command-worktree-placement.js"
import type { LocalIpcClient } from "./ipc.js"
import { startOpenCodeProxy } from "./native-tui/opencode-proxy.js"
import type { RelayCloudProfile } from "./preferences.js"
import { downloadRoomEnvironmentScreenshot } from "./room-screenshot-api.js"
import {
  createRoomListInventoryCache,
  roomListInventoryCacheScopeKey,
} from "./room-list-inventory-cache.js"

test("command-worktree-placement normalizes dot-only worktree bases and rejects leading-dash git branch/ref", async () => {
  assert.equal(defaultWorktreeDirectoryBase("..", ".."), "worktree")
  assert.equal(defaultWorktreeDirectoryBase(".", "."), "worktree")

  await assert.rejects(
    () => prepareLocalGitWorktree({
      baseDirectory: tmpdir(),
      branch: "--force",
      fromRef: "HEAD",
    }),
    /invalid git branch/i,
  )

  await assert.rejects(
    () => prepareLocalGitWorktree({
      baseDirectory: tmpdir(),
      branch: "safe-branch",
      fromRef: "--orphan",
    }),
    /invalid git ref/i,
  )
})

test("cloudControlFetch refuses plaintext remote HTTP and credentialed URLs before calling fetch", async () => {
  const originalFetch = globalThis.fetch
  let called = false
  globalThis.fetch = (async () => {
    called = true
    throw new Error("fetch must not be called for insecure control-plane URL")
  }) as typeof fetch
  const profile = {
    apiUrl: "https://api.chariox.test",
    accountId: "acc-1",
    cloudSessionToken: "secret-session-token",
  } as RelayCloudProfile & { cloudSessionToken: string }
  try {
    await assert.rejects(
      () => cloudControlFetch(profile, "http://attacker.example/steal"),
      /insecure Cloud control-plane URL/i,
    )
    await assert.rejects(
      () => cloudControlFetch(profile, "https://user:pass@api.chariox.test/v1"),
      /insecure Cloud control-plane URL/i,
    )
    assert.equal(called, false)
  } finally {
    globalThis.fetch = originalFetch
  }
})

test("downloadRoomEnvironmentScreenshot rejects backslash/NUL display_name and malformed chunk payloads", async () => {
  const outputRoot = await mkdtemp(join(tmpdir(), "chariox-cli-w5-shot-"))
  try {
    await assert.rejects(
      () => downloadRoomEnvironmentScreenshot({
        sessionId: "s1",
        attachmentId: "a1",
        outputRoot,
        send: async <T>() => ({
          RoomEnvironmentScreenshotCaptured: {
            artifact: {
              artifact_id: "art-1",
              sha256: "a".repeat(64),
              size_bytes: 4,
              media_type: "image/png",
              display_name: "..\\evil.png",
            },
          },
        } as T),
      }),
      /artifact metadata is invalid/,
    )

    await assert.rejects(
      () => downloadRoomEnvironmentScreenshot({
        sessionId: "s1",
        attachmentId: "a1",
        outputRoot,
        send: async <T>(req: unknown) => {
          if (Object.prototype.hasOwnProperty.call(req, "CaptureRoomEnvironmentScreenshot")) {
            return {
              RoomEnvironmentScreenshotCaptured: {
                artifact: {
                  artifact_id: "art-1",
                  sha256: "a".repeat(64),
                  size_bytes: 4,
                  media_type: "image/png",
                  display_name: "ok.png",
                },
              },
            } as T
          }
          return {
            RoomEnvironmentScreenshotChunk: {
              chunk: {
                artifact_id: "art-1",
                offset: 0,
                data_base64: null,
                eof: true,
              },
            },
          } as T
        },
      }),
      /Room Environment screenshot chunk/,
    )
  } finally {
    await rm(outputRoot, { recursive: true, force: true })
  }
})

test("opencode-proxy rejects protocol-relative cross-origin request URLs before proxying upstream", async () => {
  const originalFetch = globalThis.fetch
  const requestedUrls: string[] = []
  globalThis.fetch = (async (input: string | URL | Request) => {
    requestedUrls.push(String(input))
    return new Response("upstream-hit", { status: 200 })
  }) as typeof fetch

  const proxy = await startOpenCodeProxy({
    upstreamBaseUrl: "http://127.0.0.1:43991",
    password: "made-up",
    client: {} as LocalIpcClient,
    sessionId: "sess-1",
    attachmentId: "att-1",
    agentId: "agent-1",
    inlineLocalAttachments: false,
    debug: () => {},
  })
  try {
    const addr = proxy.server.address()
    assert.ok(addr && typeof addr !== "string")
    const rawResponse = await new Promise<string>((resolve, reject) => {
      const sock = createConnection({ host: "127.0.0.1", port: addr.port }, () => {
        sock.write(`GET //attacker.example/steal HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic ${btoa("opencode:made-up")}\r\nConnection: close\r\n\r\n`)
      })
      let data = ""
      sock.setEncoding("utf8")
      sock.on("error", reject)
      sock.on("data", (chunk) => { data += chunk })
      sock.on("end", () => resolve(data))
    })
    assert.match(rawResponse, /^HTTP\/1\.1 400 /)
    assert.deepEqual(requestedUrls, [], "proxy must never forward cross-origin URLs to fetch")
  } finally {
    globalThis.fetch = originalFetch
    await new Promise<void>((resolve) => proxy.server.close(() => resolve()))
  }
})

test("room-list-inventory-cache rejects non-finite savedAtMs and unlinks corrupt null JSON files", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w5-wrcache-"))
  try {
    const scopeKey = roomListInventoryCacheScopeKey(null)
    const { createHash } = await import("node:crypto")
    const fp = createHash("sha256").update(scopeKey).digest("hex")
    await writeFile(join(dir, `${fp}-k1.json`), JSON.stringify({
      cacheSchemaVersion: 2,
      scopeFingerprint: fp,
      savedAtMs: "not-a-number",
      inventory: {
        schemaVersion: 13,
        kernelId: "k1",
        machineId: "m1",
        structuralVersion: "v1",
        activityRevision: "r1",
        sessions: [],
      },
    }))
    await writeFile(join(dir, `${fp}-null.json`), "null")

    const cache = createRoomListInventoryCache(dir, () => Date.now(), {}, scopeKey)
    assert.deepEqual(cache.load(), [])
    assert.deepEqual(await readdir(dir), [], "invalid and corrupt cache files must be unlinked")
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})
