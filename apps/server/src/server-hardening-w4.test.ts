import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { PassThrough } from "node:stream"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { finalOutputText, normalizeFinalOutput } from "./publication-final-output.js"
import {
  exitWhenParentPipeCloses,
  PUBLICATION_PARENT_PIPE_ENV,
} from "./publication-parent-pipe.js"
import { validatePublicationRequirements } from "./publication-requirements.js"
import {
  ensurePublicationRuntimeAttached,
  pumpPublicationRuntime,
} from "./publication-runtime-pump.js"
import type { WorkflowPublicationConfig, WorkflowRun } from "./publication-types.js"
import { visibleAssistantWorkflowMessage } from "./publication-workflow-message-visibility.js"
import {
  defaultWorkflowCallKernelEndpoint,
  parseWorkflowCallArgs,
  readWorkflowCallStdin,
} from "./workflow-call.js"

const workflowCallEntry = fileURLToPath(new URL("./workflow-call.js", import.meta.url))

function samplePublication(id: string): WorkflowPublicationConfig {
  return {
    publication_id: id,
    session_id: `session-${id}`,
    workflow_ref: "workflow-1",
    endpoint_ref: "endpoint-1",
    kernel_endpoint: "ws://127.0.0.1:43118",
    mode: "sync",
    sync_timeout_ms: 5_000,
    poll_ms: 50,
    hook_id: "hook-1",
    transport: "human_http",
    route: "/ask",
    methods: ["POST"],
  }
}

test("publication requirements reject null, non-array legacy lists, non-object entries, and kernel errors loudly", async () => {
  const unusedClient = {
    send: async () => assert.fail("invalid requirements must fail before kernel lookup"),
  }

  await assert.rejects(
    () => validatePublicationRequirements(null as never, unusedClient),
    /publication requirements must be an object/,
  )

  await assert.rejects(
    () => validatePublicationRequirements({
      schema_version: 1,
      mcps: "my-mcp" as never,
    }, unusedClient),
    /publication requirements mcps must be an array/,
  )

  await assert.rejects(
    () => validatePublicationRequirements({
      schema_version: 1,
      mcps: [null as never],
    }, unusedClient),
    /publication requirements mcps\[0\] must be an object/,
  )

  await assert.rejects(
    () => validatePublicationRequirements({
      schema_version: 1,
      mcps: [{ name: "github" }],
    }, {
      send: async () => ({ Error: { message: "kernel unavailable" } }),
    }),
    /kernel lookup failed.*kernel unavailable/i,
  )
})

test("publication runtime pump ignores blank attachment ids and evicts stale cache after exhausted projection race", async () => {
  const pubBlank = samplePublication("blank-att")
  const attachmentId = await ensurePublicationRuntimeAttached({
    send: async () => ({ SessionAttached: { attachment: { id: "   " } } }),
  }, pubBlank, "client-fallback-id")
  assert.equal(attachmentId, "client-fallback-id")

  const pubRace = samplePublication("exhausted-race")
  let attachCalls = 0
  let pumpCalls = 0
  const client = {
    send: async (request: Record<string, unknown>) => {
      if ("AttachToSession" in request) {
        attachCalls += 1
        return { SessionAttached: { attachment: { id: `att-${attachCalls}` } } }
      }
      if ("PumpTerminalOutput" in request) {
        pumpCalls += 1
        if (pumpCalls <= 5) {
          throw new Error("attachment `att-1` does not belong to session")
        }
        return { Ok: null }
      }
      throw new Error(`unexpected request: ${JSON.stringify(request)}`)
    },
  }

  await assert.rejects(
    () => pumpPublicationRuntime(client, pubRace),
    /does not belong to session/,
  )
  const attachesAfterFailure = attachCalls
  await pumpPublicationRuntime(client, pubRace)
  assert.equal(
    attachCalls,
    attachesAfterFailure + 1,
    "exhausted projection race must evict stale attachment cache before throwing so next pump re-attaches",
  )
})

test("exitWhenParentPipeCloses handles already-ended/destroyed stdin and fires exit at most once", async () => {
  const alreadyEnded = new PassThrough()
  alreadyEnded.end()
  alreadyEnded.resume()
  await new Promise((resolve) => setImmediate(resolve))

  let endedExits = 0
  const armed = exitWhenParentPipeCloses(
    { [PUBLICATION_PARENT_PIPE_ENV]: "1" },
    alreadyEnded,
    () => { endedExits += 1 },
  )
  assert.equal(armed, true)
  await new Promise((resolve) => setImmediate(resolve))
  assert.equal(endedExits, 1, "already-ended stdin must still trigger exit once")

  const destroyedStream = new PassThrough()
  let destroyExits = 0
  exitWhenParentPipeCloses(
    { [PUBLICATION_PARENT_PIPE_ENV]: "1" },
    destroyedStream,
    () => { destroyExits += 1 },
  )
  destroyedStream.destroy(new Error("parent pipe broken"))
  await new Promise((resolve) => setImmediate(resolve))
  assert.equal(destroyExits, 1, "error + close on parent pipe must trigger exit exactly once")
})

test("visibleAssistantWorkflowMessage sanitizes circular parsed_handoff_payload without stack overflow", () => {
  const shared = { ok: true, completion: { summary: "strip-me", value: 42 } }
  const circular: Record<string, unknown> = {
    completion: { summary: "internal reasoning", status: "done" },
    first: shared,
    second: shared,
  }
  circular.self = circular

  const message = {
    id: "msg-1",
    handoff_payload: JSON.stringify({ completion: { summary: "secret", status: "ok" } }),
    parsed_handoff_payload: circular,
  } as unknown as NonNullable<WorkflowRun["messages"]>[number]

  const visible = visibleAssistantWorkflowMessage(message) as Record<string, unknown>
  const parsed = visible.parsed_handoff_payload as Record<string, unknown>
  assert.deepEqual(parsed.completion, { status: "done" })
  assert.deepEqual(parsed.first, { ok: true, completion: { value: 42 } })
  assert.deepEqual(parsed.second, { ok: true, completion: { value: 42 } })
  assert.equal(parsed.self, "[Circular]")
  assert.doesNotThrow(() => JSON.stringify(visible))
  assert.equal(
    visible.handoff_payload,
    JSON.stringify({ completion: { status: "ok" } }),
  )
})

test("finalOutputText always returns a string for non-JSON-serializable values", () => {
  assert.equal(typeof finalOutputText(() => "hi"), "string")
  assert.equal(typeof finalOutputText(Symbol("tok")), "string")
  assert.equal(finalOutputText(Symbol("tok")), "Symbol(tok)")
  assert.equal(finalOutputText({ toJSON: () => undefined }), "[object Object]")
  assert.equal(normalizeFinalOutput({ message: Symbol("tok") }).text, "Symbol(tok)")
})

test("workflow-call CLI rejects extra positionals, partial session/publication flags, and invalid CHARIOX_KERNEL_PORT", () => {
  const cleanEnv: NodeJS.ProcessEnv = { ...process.env }
  for (const key of Object.keys(cleanEnv)) {
    if (key.startsWith("CHARIOX_KERNEL_") || key.startsWith("CHARIOX_PUBLICATION_")) {
      delete cleanEnv[key]
    }
  }

  const extraPos = spawnSync(process.execPath, [workflowCallEntry, "pub-1", "pub-2"], {
    encoding: "utf8",
    env: cleanEnv,
  })
  assert.notEqual(extraPos.status, 0)
  assert.match(extraPos.stderr, /unexpected argument: pub-2/)

  const partialSession = spawnSync(process.execPath, [workflowCallEntry, "--session-id", "sess-1"], {
    encoding: "utf8",
    env: cleanEnv,
  })
  assert.notEqual(partialSession.status, 0)
  assert.match(partialSession.stderr, /--session-id and --publication-id must be provided together/)

  const badPort = spawnSync(
    process.execPath,
    [workflowCallEntry, "--session-id", "sess-1", "--publication-id", "pub-1"],
    {
      encoding: "utf8",
      env: {
        ...cleanEnv,
        CHARIOX_KERNEL_URL: "   ",
        CHARIOX_KERNEL_PORT: "notaport",
      },
    },
  )
  assert.notEqual(badPort.status, 0)
  assert.match(badPort.stderr, /CHARIOX_KERNEL_PORT/)
})

test("workflow-call helpers preserve split multi-byte UTF-8 stdin, cap stdin size, and validate endpoint/args", async () => {
  const rocketBytes = Buffer.from(JSON.stringify({ emoji: "🚀" }), "utf8")
  const splitAt = rocketBytes.indexOf(0xf0) + 2
  const decoded = await readWorkflowCallStdin((async function* () {
    yield rocketBytes.subarray(0, splitAt)
    yield rocketBytes.subarray(splitAt)
  })())
  assert.deepEqual(JSON.parse(decoded), { emoji: "🚀" })

  await assert.rejects(
    () => readWorkflowCallStdin((async function* () {
      yield Buffer.alloc(32, 0x61)
    })(), 16),
    /exceeds maximum size of 16 bytes/,
  )

  assert.equal(
    defaultWorkflowCallKernelEndpoint({ CHARIOX_KERNEL_URL: "  ", CHARIOX_KERNEL_HOST: "127.0.0.1", CHARIOX_KERNEL_PORT: "43119" }),
    "ws://127.0.0.1:43119",
  )
  assert.throws(
    () => defaultWorkflowCallKernelEndpoint({ CHARIOX_KERNEL_PORT: "70000" }),
    /CHARIOX_KERNEL_PORT/,
  )
  assert.deepEqual(
    parseWorkflowCallArgs(["--session-id", "s1", "--publication-id", "p1", "--mode", "async"]),
    { sessionId: "s1", publicationId: "p1", mode: "async" },
  )
})
