// Row 844: catalog workflows keep one installed copy per entry + version, and each run pins its catalog entry + version.
// Real chariox-kernel binary + real provider (default opencode/big-pickle) + real WorkflowRegistry + cold restart persistence.
// Usage:
//   node scripts/drills/workflow-registry-version.mjs \
//     --kernel-binary <path/to/chariox-kernel> \
//     --state-root /root/.chariox/dev/machine20/drill/r844 \
//     --evidence-dir /root/.codex/evidence/browser-resume-20260930/machine20/r844/live \
//     [--provider opencode] [--model opencode/big-pickle]
import { createHash } from "node:crypto"
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import {
  createDefaultShellContext,
  parseShellCommand,
} from "../../packages/kernel-client/dist/shell-core.js"
import { executeShellCommand } from "../../packages/kernel-client/dist/shell-executor.js"
import { drillFlags, startDrillKernel, until } from "./own-kernel.mjs"

const { flags, need } = drillFlags(process.argv)
const binary = need("--kernel-binary")
const stateRoot = need("--state-root")
const evidence = need("--evidence-dir")
const provider = flags.get("--provider") ?? "opencode"
const model = flags.get("--model") ?? "opencode/big-pickle"

const checks = []
function recordCheck(k, id, passed, detail) {
  checks.push({ id, status: passed ? "PASS" : "FAIL", detail })
  writeFileSync(join(evidence, "verdict.json"), JSON.stringify({ checks }, null, 2) + "\n")
  k.note(id, { passed })
}

const V1_SOURCE = `
workflow.define({ alias: "catalog_flow", maxConcurrent: 2 })
const worker = workflow.node({
  handle: "worker",
  agent: workflow.newAgent({ alias: "worker-v1", provider: "${provider}", model: "${model}" }),
  instructions: "Version 1 catalog instructions. Reply with V1_OK.",
  canCompleteWorkflowRun: true
})
workflow.endpoint(worker, { handle: "entry", alias: "entry" })
`

const V2_SOURCE = `
workflow.define({ alias: "catalog_flow", maxConcurrent: 2 })
const worker = workflow.node({
  handle: "worker",
  agent: workflow.newAgent({ alias: "worker-v2", provider: "${provider}", model: "${model}" }),
  instructions: "Version 2 catalog instructions. Reply with V2_OK.",
  canCompleteWorkflowRun: true
})
workflow.endpoint(worker, { handle: "entry", alias: "entry" })
`

const k = await startDrillKernel({
  label: "wf844",
  binary,
  stateRoot,
  evidence,
  extraEnv: { CHARIOX_ROOM_AGENT_TOOLS: "1" },
})

const binarySha256 = createHash("sha256").update(readFileSync(binary)).digest("hex")
const kernelPids = [k.pid]
let exitCode = 0

try {
  k.note("binary", { binary, sha256: binarySha256, pid: k.pid, provider, model })
  const profile = (await k.rpc({
    GetProviderAccountProfile: { provider, account_profile: "default" },
  })).ProviderAccountProfile.profile.profile_id
  const work = join(k.dir, "work", "wf844")
  mkdirSync(work, { recursive: true })
  const created = (await k.rpc({
    CreateSession: {
      workspace_id: work,
      worktree_id: work,
      alias: "wf844",
      agent_defaults: {
        provider,
        account_profile: profile,
        model,
        effort: "low",
        permission_level: "yolo",
      },
    },
  })).SessionCreated
  const room = created.session.id
  const attached = (await k.rpc({
    AttachToSession: {
      session_id: room,
      client_id: "wf844-owner",
      capability_level: "FullTerminal",
    },
  })).SessionAttached.attachment.id
  await k.client.subscribeToKernelEvents(room, attached)

  const addCatalog = async (source) => (await k.rpc({
    AddWorkflowRegistryEntry: {
      session_id: room,
      name: "catalog-flow",
      scope: "user",
      node_path: process.execPath,
      source: {
        kind: "single_file",
        source,
        source_path: "catalog-flow.js",
      },
    },
  })).WorkflowRegistryEntryAdded.entry

  const runCatalog = async (prompt) => (await k.rpc({
    RunWorkflowRegistryEntry: {
      session_id: room,
      name: "catalog-flow",
      parameters: {},
      provider_rebindings: [],
      agent_rebindings: [],
      endpoint: "entry",
      queue_ref: null,
      prompt,
    },
  })).WorkflowRegistryEntryRun

  const getRun = async (runId) => (await k.rpc({
    GetWorkflowRun: { session_id: room, workflow_run_ref: runId },
  })).WorkflowRun.workflow_run

  const listWorkflows = async () => (await k.rpc({
    ListWorkflows: { session_id: room },
  })).WorkflowsListed.workflows

  const listRuns = async (workflowRef = null) => (await k.rpc({
    ListWorkflowRuns: { session_id: room, workflow_ref: workflowRef, cursor: null, limit: null },
  })).WorkflowRunsListed.workflow_runs

  // Cell 1: two starts of same entry + version reuse ONE installed copy with zero duplicate node agents.
  const entryV1 = await addCatalog(V1_SOURCE)
  const v1Version = entryV1.version
  const first = await runCatalog("first v1 live run")
  const wfV1 = first.result.apply.apply.workflow_id
  const run1Id = first.result.invocation.workflow_run.id
  const agentsAfterFirst = first.session.agents.length

  const second = await runCatalog("second v1 live run")
  const wfV1Second = second.result.apply.apply.workflow_id
  const run2Id = second.result.invocation.kind === "started"
    ? second.result.invocation.workflow_run.id
    : second.result.invocation.queued_prompt?.workflow_run_id ?? null

  recordCheck(
    k,
    "R844-REUSE-ONE-COPY",
    typeof v1Version === "string"
      && v1Version === entryV1.source_sha256
      && wfV1 === wfV1Second
      && second.session.workflows.length === 1
      && second.session.agents.length === agentsAfterFirst
      && first.result.invocation.workflow_run.registry_source?.entry_name === "catalog-flow"
      && first.result.invocation.workflow_run.registry_source?.version === v1Version
      && typeof run2Id === "string",
    {
      v1_version: v1Version,
      wf_v1_first: wfV1,
      wf_v1_second: wfV1Second,
      workflow_count: second.session.workflows.length,
      agents_after_first: agentsAfterFirst,
      agents_after_second: second.session.agents.length,
      run1_id: run1Id,
      run2_id: run2Id,
      second_invocation_kind: second.result.invocation.kind,
    },
  )

  // Cell 2: queued/in-flight run started before a catalog update keeps v1 copy & version after update.
  await k.rpc({
    DeleteWorkflowRegistryEntry: {
      session_id: room,
      name: "catalog-flow",
      scope: "user",
    },
  })
  const entryV2 = await addCatalog(V2_SOURCE)
  const v2Version = entryV2.version

  // Stop run1 so queued run2 starts on v1 AFTER the catalog updated to v2.
  await k.rpc({
    CancelWorkflowRun: {
      session_id: room,
      workflow_run_ref: run1Id,
    },
  }).catch(() => {})
  const queuedRunId = run2Id
  const queuedStartedRun = await until(
    async () => (await listRuns(wfV1)).find((r) => r.id === queuedRunId) ?? null,
    "queued v1 run starts after catalog update",
    30000,
  )
  const wfV1Record = (await listWorkflows()).find((w) => w.id === wfV1)
  const wfV1Instructions = wfV1Record?.nodes?.[0]?.instructions ?? null

  recordCheck(
    k,
    "R844-IN-FLIGHT-KEEPS-OLD-VERSION",
    wfV1Second === wfV1
      && typeof queuedRunId === "string"
      && v2Version !== v1Version
      && queuedStartedRun.workflow_id === wfV1
      && queuedStartedRun.registry_source?.entry_name === "catalog-flow"
      && queuedStartedRun.registry_source?.version === v1Version
      && wfV1Instructions === "Version 1 catalog instructions. Reply with V1_OK.",
    {
      queued_run_id: queuedRunId,
      queued_run_workflow_id: queuedStartedRun.workflow_id,
      queued_run_registry_source: queuedStartedRun.registry_source,
      v1_version: v1Version,
      v2_version: v2Version,
      wf_v1_instructions: wfV1Instructions,
    },
  )

  // Cell 3: start after catalog update installs ONE v2 copy and a second start reuses it.
  const v2First = await runCatalog("first v2 live run")
  const wfV2 = v2First.result.apply.apply.workflow_id
  const runV2FirstId = v2First.result.invocation.workflow_run.id
  const agentsAfterV2First = v2First.session.agents.length

  const v2Second = await runCatalog("second v2 live run")
  const wfV2Second = v2Second.result.apply.apply.workflow_id
  const runV2SecondId = v2Second.result.invocation.kind === "started"
    ? v2Second.result.invocation.workflow_run.id
    : v2Second.result.invocation.queued_prompt?.workflow_run_id ?? null

  recordCheck(
    k,
    "R844-NEW-START-USES-NEW-VERSION",
    wfV2 !== wfV1
      && wfV2Second === wfV2
      && v2Second.session.workflows.length === 2
      && v2Second.session.agents.length === agentsAfterV2First
      && v2First.result.invocation.workflow_run.registry_source?.version === v2Version
      && typeof runV2SecondId === "string",
    {
      wf_v1: wfV1,
      wf_v2_first: wfV2,
      wf_v2_second: wfV2Second,
      workflow_count: v2Second.session.workflows.length,
      agents_after_v2_first: agentsAfterV2First,
      agents_after_v2_second: v2Second.session.agents.length,
      run_v2_first: runV2FirstId,
      run_v2_second: runV2SecondId,
      v2_second_invocation_kind: v2Second.result.invocation.kind,
    },
  )

  // Cell 4: run details (RPC, shell formatting, non-catalog omission, cold restart persistence) show catalog entry + version.
  const manualRoom = (await k.rpc({
    CreateSession: {
      workspace_id: work,
      worktree_id: work,
      alias: "wf844-manual",
      agent_defaults: {
        provider,
        account_profile: profile,
        model,
        effort: "low",
        permission_level: "yolo",
      },
    },
  })).SessionCreated.session.id
  const manualWf = (await k.rpc({ CreateWorkflow: { session_id: manualRoom, alias: "manual-flow" } })).WorkflowCreated.workflow
  const manualAgent = (await k.rpc({
    SpawnAgent: {
      session_id: manualRoom,
      provider,
      account_profile: profile,
      alias: "manual-worker",
      model,
      effort: "low",
      permission_level: "yolo",
    },
  })).AgentSpawned.agent
  const manualNode = (await k.rpc({
    AddWorkflowNode: { session_id: manualRoom, workflow_ref: manualWf.id, agent_id: manualAgent.id },
  })).WorkflowNodeAdded.node
  await k.rpc({
    SetWorkflowNodeCanCompleteRun: {
      session_id: manualRoom,
      workflow_ref: manualWf.id,
      node_id: manualNode.id,
      can_complete_workflow_run: true,
    },
  })
  const manualEp = (await k.rpc({
    CreateWorkflowEndpoint: { session_id: manualRoom, workflow_ref: manualWf.id, entry_node_id: manualNode.id, alias: "entry" },
  })).WorkflowEndpointCreated.endpoint
  const manualRunResp = (await k.rpc({
    InvokeWorkflowEndpoint: {
      session_id: manualRoom,
      workflow_ref: manualWf.id,
      endpoint_ref: manualEp.id,
      prompt: "manual non-catalog run",
      queue_ref: null,
      publication_invocation: null,
    },
  })).WorkflowRunInvoked
  const manualRunId = manualRunResp.workflow_run.id

  const shellCtx = createDefaultShellContext({ workspace: work, worktree: work, sessionId: room, workflowId: wfV2 })
  const shellRuns = await executeShellCommand(parseShellCommand("workflow runs"), shellCtx, { client: k.client })
  const shellRunShowV1 = await executeShellCommand(parseShellCommand(`workflow run-show ${run1Id}`), shellCtx, { client: k.client })
  const shellRunShowV2 = await executeShellCommand(parseShellCommand(`workflow run-show ${runV2FirstId}`), shellCtx, { client: k.client })
  const shellWfShowV2 = await executeShellCommand(parseShellCommand(`workflow show ${wfV2}`), shellCtx, { client: k.client })
  const shellRegGet = await executeShellCommand(parseShellCommand("workflow registry get catalog-flow"), shellCtx, { client: k.client })

  // Stop active provider turns before cold restart for a clean restart check.
  for (const [sid, rid] of [[room, queuedRunId], [room, runV2FirstId], [manualRoom, manualRunId]]) {
    await k.rpc({ CancelWorkflowRun: { session_id: sid, workflow_run_ref: rid } }).catch(() => {})
  }

  // Cold restart real kernel and re-read from SQLite durable state.
  const restartedPid = await k.coldRestart()
  kernelPids.push(restartedPid)

  const run1AfterRestart = await getRun(run1Id)
  const queuedAfterRestart = await getRun(queuedRunId)
  const runV2AfterRestart = await getRun(runV2FirstId)
  const manualAfterRestart = (await k.rpc({
    GetWorkflowRun: { session_id: manualRoom, workflow_run_ref: manualRunId },
  })).WorkflowRun.workflow_run
  const workflowsAfterRestart = await listWorkflows()
  const wfV1AfterRestart = workflowsAfterRestart.find((w) => w.id === wfV1)
  const wfV2AfterRestart = workflowsAfterRestart.find((w) => w.id === wfV2)

  const v1Short = v1Version.slice(0, 12)
  const v2Short = v2Version.slice(0, 12)
  recordCheck(
    k,
    "R844-RUN-DETAILS-SHOW-VERSION",
    shellRuns.ok
      && (shellRuns.message ?? "").includes(`catalog=catalog-flow@${v1Short}`)
      && (shellRuns.message ?? "").includes(`catalog=catalog-flow@${v2Short}`)
      && shellRunShowV1.ok
      && (shellRunShowV1.message ?? "").includes(`"version": "${v1Version}"`)
      && shellRunShowV2.ok
      && (shellRunShowV2.message ?? "").includes(`"version": "${v2Version}"`)
      && shellWfShowV2.ok
      && (shellWfShowV2.message ?? "").includes(`catalog=catalog-flow@${v2Short}`)
      && shellRegGet.ok
      && (shellRegGet.message ?? "").includes(`version=${v2Version}`)
      && run1AfterRestart.registry_source?.entry_name === "catalog-flow"
      && run1AfterRestart.registry_source?.version === v1Version
      && queuedAfterRestart.registry_source?.version === v1Version
      && runV2AfterRestart.registry_source?.version === v2Version
      && manualAfterRestart.registry_source == null
      && wfV1AfterRestart?.registry_source?.version === v1Version
      && wfV2AfterRestart?.registry_source?.version === v2Version,
    {
      shell_runs_sample: shellRuns.message,
      shell_wf_show_v2: shellWfShowV2.message,
      shell_reg_get: shellRegGet.message,
      after_restart: {
        kernel_pids: kernelPids,
        run1_source: run1AfterRestart.registry_source,
        queued_source: queuedAfterRestart.registry_source,
        run_v2_source: runV2AfterRestart.registry_source,
        manual_source: manualAfterRestart.registry_source ?? null,
        wf_v1_source: wfV1AfterRestart?.registry_source ?? null,
        wf_v2_source: wfV2AfterRestart?.registry_source ?? null,
      },
    },
  )

  const summary = {
    row: 844,
    provider,
    model,
    binary,
    binary_sha256: binarySha256,
    kernel_pids: kernelPids,
    all_passed: checks.every((c) => c.status === "PASS"),
    checks,
  }
  const summaryPath = join(evidence, "live-drill.json")
  writeFileSync(summaryPath, JSON.stringify(summary, null, 2) + "\n")
  chmodSync(summaryPath, 0o644)
  chmodSync(join(evidence, "verdict.json"), 0o644)
  if (!summary.all_passed) exitCode = 1
} catch (error) {
  exitCode = 1
  k.note("error", { message: error?.stack ?? String(error) })
  throw error
} finally {
  await k.stop()
}

process.exit(exitCode)
