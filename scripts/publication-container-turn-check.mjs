#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//
// End-to-end hardened container check for workflow publication startup and one
// real workflow turn (Row 2210). Runs either a built publication runtime image
// (`--image <tag>`) or a real `chariox-kernel` binary + `apps/server` inside a
// hardened Docker container (`--kernel-bin <path>`).
import assert from "node:assert/strict"
import { createHmac, randomUUID } from "node:crypto"
import { execFile } from "node:child_process"
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { promisify } from "node:util"
import { setTimeout as delay } from "node:timers/promises"

import { drillDockerLabels } from "./lib/drill-docker-owner.mjs"

const execFileAsync = promisify(execFile)
const repoRoot = resolve(import.meta.dirname, "..")

function parseArgs(argv) {
  const options = {
    image: null,
    kernelBin: null,
    baseImage: "node:22-trixie-slim",
    nodeImage: null,
    timeoutMs: 45_000,
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === "--image") options.image = argv[++i]
    else if (arg === "--kernel-bin") options.kernelBin = resolve(argv[++i])
    else if (arg === "--base-image") options.baseImage = argv[++i]
    else if (arg === "--node-image") options.nodeImage = argv[++i]
    else if (arg === "--timeout-ms") options.timeoutMs = Number(argv[++i])
    else throw new Error(`unknown argument: ${arg}`)
  }
  if (!options.image && !options.kernelBin) {
    throw new Error("pass either --image <publication-image> or --kernel-bin <path-to-chariox-kernel>")
  }
  return options
}

async function freeLoopbackPort() {
  const server = createServer()
  await new Promise((res, rej) => {
    server.once("error", rej)
    server.listen(0, "127.0.0.1", res)
  })
  const addr = server.address()
  await new Promise((res) => server.close(res))
  return addr.port
}

function base64Url(value) {
  return Buffer.from(value).toString("base64url")
}

function signCallerClaims({ secret, deploymentId, environmentId, invocationId }) {
  const now = Math.floor(Date.now() / 1000)
  const header = base64Url(JSON.stringify({ alg: "HS256", typ: "JWT" }))
  const payload = base64Url(JSON.stringify({
    iss: "chariox-cloud",
    aud: deploymentId,
    sub: "deployment-check-caller",
    org: "deployment-check-org",
    deployment_id: deploymentId,
    environment_id: environmentId,
    invocation_id: invocationId,
    nonce: randomUUID(),
    roles: ["caller"],
    iat: now,
    exp: now + 60,
  }))
  const unsigned = `${header}.${payload}`
  const sig = createHmac("sha256", secret).update(unsigned).digest("base64url")
  return `${unsigned}.${sig}`
}

async function buildTightBwrapSeccomp(destPath) {
  const base = JSON.parse(
    await readFile(join(repoRoot, "apps/kernel/slice-linux-docker/chromium-seccomp.json"), "utf8"),
  )
  base.syscalls.push({
    names: ["mount", "umount2", "pivot_root"],
    action: "SCMP_ACT_ALLOW",
    args: [],
    comment: "Allow Bubblewrap mount namespace setup for provider state confinement",
  })
  await writeFile(destPath, `${JSON.stringify(base)}\n`, { mode: 0o444 })
}

async function createPublicationPackage(packageDir) {
  await mkdir(join(packageDir, "runtime-capabilities", "user", "skills", "deploy-helper"), {
    recursive: true,
    mode: 0o755,
  })
  await mkdir(join(packageDir, "runtime-capabilities", "user", "credentials"), {
    recursive: true,
    mode: 0o755,
  })
  for (const dir of [
    packageDir,
    join(packageDir, "runtime-capabilities"),
    join(packageDir, "runtime-capabilities", "user"),
    join(packageDir, "runtime-capabilities", "user", "credentials"),
    join(packageDir, "runtime-capabilities", "user", "skills"),
    join(packageDir, "runtime-capabilities", "user", "skills", "deploy-helper"),
  ]) {
    await chmod(dir, 0o755)
  }

  const writePublicJson = async (file, value) => {
    const target = join(packageDir, file)
    await writeFile(target, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o644 })
    await chmod(target, 0o644)
  }

  await writeFile(
    join(packageDir, "runtime-capabilities", "user", "skills", "deploy-helper", "SKILL.md"),
    "---\nname: deploy-helper\ndescription: Deployed skill\n---\nDeployed.\n",
    { mode: 0o644 },
  )
  await chmod(
    join(packageDir, "runtime-capabilities", "user", "skills", "deploy-helper", "SKILL.md"),
    0o644,
  )

  await writePublicJson("publication.json", {
    schema_version: 1,
    package_version: 4,
    publication_id: "pub-r2210-check",
    source_session_id: "session-r2210-src",
    workflow_id: "workflow-r2210",
    deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
    default_bindings_path: "bindings.local.json",
    hooks: [{
      id: "hook-r2210",
      transport: "human_http",
      endpoint_id: "endpoint-r2210",
      route: "/",
      methods: ["GET", "POST"],
      mode: "sync",
    }],
  })
  const digest = `sha256:${"a".repeat(64)}`
  await writePublicJson("deployment-contract.json", {
    schema_version: 1,
    package_id: digest,
    artifact: {
      content_digest: digest,
      digest_algorithm: "sha256",
      digest_scope: "package_files_excluding_deployment_contract",
    },
    source: {
      publication_id: "pub-r2210-check",
      session_id: "session-r2210-src",
      workflow_id: "workflow-r2210",
      endpoint_id: "endpoint-r2210",
      creator_user_id: "user-r2210",
      captured_at_ms: 1,
    },
    compatibility: {
      package_version: 4,
      minimum_kernel_version: "0.1.0",
      minimum_local_daemon_protocol_version: 1,
    },
    routes: [{ id: "hook-r2210", required_roles: ["caller"] }],
    provider_requirements: [{
      slot_id: "provider:dev-stub",
      provider: "dev-stub",
    }],
    credential_slots: [{
      slot_id: "provider:dev-stub",
      allowed_destination_ids: [],
    }],
    configuration: [{
      kind: "provider_profile",
      agent_id: "agent-r2210",
      allowed_providers: ["dev-stub"],
      captured: { provider: "dev-stub" },
    }],
    capabilities: {
      extensions: [],
      network: {
        policy_version: 1,
        default_action: "deny",
        destinations: [],
        provider_access: [{
          slot_id: "provider:dev-stub",
          bundle_kind: "development_stub",
          bundle_id: "dev-stub-v1",
        }],
      },
    },
    resources: {},
    presentation: {},
    signatures: [],
  })
  await writePublicJson("bindings.local.json", {
    schema_version: 1,
    publication_id: "pub-r2210-check",
    workflow_id: "workflow-r2210",
    endpoint_id: "endpoint-r2210",
    hook_id: "hook-r2210",
    agents: {
      "agent-r2210": {
        provider: "dev-stub",
        model: "workflow-single-turn-node",
      },
    },
  })
  await writePublicJson("workflow.snapshot.json", {
    schema_version: 1,
    source_session: {
      id: "session-r2210-src",
      workspace_id: "/workspace",
      worktree_id: "/workspace",
    },
    workflow: {
      id: "workflow-r2210",
      alias: "r2210-check",
      nodes: [{
        id: "node-1",
        agent_id: "agent-r2210",
        instructions: "Answer briefly.",
      }],
      edges: [],
      endpoints: [{
        id: "endpoint-r2210",
        entry_node_id: "node-1",
        alias: "default",
      }],
    },
    endpoint: {
      id: "endpoint-r2210",
      entry_node_id: "node-1",
      alias: "default",
    },
    agents: [{
      id: "agent-r2210",
      agent_ref: "agent-ref-r2210",
      session_id: "session-r2210-src",
      alias: "worker",
      provider: "dev-stub",
      model: "workflow-single-turn-node",
      effort: "low",
      worktree_id: "/workspace",
      state: "Idle",
      is_processing: false,
      position: { row: 0, col: 0, row_span: 1, col_span: 1 },
      created_at_ms: 0,
      last_activity_at_ms: 0,
    }],
  })
  await writePublicJson("requirements.json", { schema_version: 1 })
}

async function prepareRuntimeOverlayImage({ baseImage, nodeImage, kernelBin, root }) {
  const imageTag = `chariox-r2210-check:${Date.now()}-${process.pid}`
  const buildDir = join(root, "image-ctx")
  await mkdir(join(buildDir, "bin"), { recursive: true })
  await copyFile(kernelBin, join(buildDir, "bin", "chariox-kernel"))
  await chmod(join(buildDir, "bin", "chariox-kernel"), 0o755)
  await copyFile(join(repoRoot, "docker/publication/entrypoint.sh"), join(buildDir, "bin", "chariox-publication-container"))
  await chmod(join(buildDir, "bin", "chariox-publication-container"), 0o755)
  await copyFile(join(repoRoot, "docker/publication/wait-for-tcp.mjs"), join(buildDir, "bin", "chariox-wait-for-tcp.mjs"))
  await chmod(join(buildDir, "bin", "chariox-wait-for-tcp.mjs"), 0o755)
  await copyFile("/usr/bin/bwrap", join(buildDir, "bin", "bwrap"))
  await chmod(join(buildDir, "bin", "bwrap"), 0o755)

  const dockerfile = [
    `FROM ${baseImage}`,
    "RUN useradd --create-home --uid 1001 --shell /bin/bash chariox \\",
    "  && useradd --create-home --uid 1002 --shell /usr/sbin/nologin chariox-action \\",
    "  && useradd --create-home --uid 1003 --shell /usr/sbin/nologin chariox-gateway \\",
    "  && mkdir -p /var/lib/chariox /workspace /opt/chariox-toolchain/node_modules/.bin \\",
    "  && chmod 755 /var/lib/chariox \\",
    "  && chown -R chariox:chariox /home/chariox /workspace \\",
    "  && chown -R chariox-action:chariox-action /home/chariox-action \\",
    "  && chown -R chariox-gateway:chariox-gateway /home/chariox-gateway \\",
    "  && chmod 700 /home/chariox /home/chariox-action /home/chariox-gateway \\",
    "  && rm -f /etc/machine-id /var/lib/dbus/machine-id",
    "COPY bin/chariox-kernel /usr/local/bin/chariox-kernel",
    "COPY bin/chariox-publication-container /usr/local/bin/chariox-publication-container",
    "COPY bin/chariox-wait-for-tcp.mjs /usr/local/bin/chariox-wait-for-tcp.mjs",
    "COPY bin/bwrap /usr/bin/bwrap",
    ...(nodeImage ? [`COPY --from=${nodeImage} /usr/local/bin/node /usr/local/bin/node`] : []),
    "ENV HOME=/home/chariox",
    "ENV CHARIOX_CONFIG_DIR=/home/chariox/.config/chariox",
    "ENV CHARIOX_DATA_DIR=/home/chariox/.local/share/chariox",
    "ENV CHARIOX_RUNTIME_DIR=/home/chariox/.cache/chariox/runtime",
    "ENV CHARIOX_SESSION_HISTORY_DIR=/home/chariox/.local/share/chariox/sessions",
    "ENV CHARIOX_KERNEL_HOST=127.0.0.1",
    "ENV CHARIOX_KERNEL_PORT=43118",
    "ENV HOST=0.0.0.0",
    "ENV PORT=3000",
    'ENTRYPOINT ["/usr/local/bin/chariox-publication-container"]',
    'CMD ["standalone"]',
    "",
  ].join("\n")
  await writeFile(join(buildDir, "Dockerfile"), dockerfile)
  await execFileAsync("docker", ["build", "-q", "-t", imageTag, buildDir], { timeout: 120_000 })
  return imageTag
}

async function waitForHealth(baseUrl, deadline) {
  let lastError = "no response"
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`${baseUrl}/health`, { signal: AbortSignal.timeout(3_000) })
      if (response.ok) {
        return await response.json()
      }
      lastError = `HTTP ${response.status}`
      await response.body?.cancel()
    } catch (error) {
      lastError = error instanceof Error ? error.message : String(error)
    }
    await delay(250)
  }
  throw new Error(`publication container did not become healthy at ${baseUrl}/health: ${lastError}`)
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  const root = await mkdtemp(join(tmpdir(), "chariox-r2210-container-check-"))
  const packageDir = join(root, "publication")
  const seccompPath = join(root, "publication-seccomp.json")
  const callerClaimsPath = join(root, "caller-claims.json")
  const callerClaimsSecret = "r2210-container-check-caller-claims-secret-0123456789abcdef"
  const deploymentId = "deploy-r2210-check"
  const environmentId = "env-r2210-check"
  const containerName = `chariox-r2210-check-${process.pid}-${Date.now()}`
  let builtOverlayTag = null

  try {
    await createPublicationPackage(packageDir)
    await buildTightBwrapSeccomp(seccompPath)
    await writeFile(callerClaimsPath, `${JSON.stringify({
      schema_version: 1,
      deployment_id: deploymentId,
      environment_id: environmentId,
      secret: callerClaimsSecret,
    })}\n`, { mode: 0o600 })
    await chmod(callerClaimsPath, 0o600)

    const image = options.image ?? (builtOverlayTag = await prepareRuntimeOverlayImage({
      baseImage: options.baseImage,
      nodeImage: options.nodeImage,
      kernelBin: options.kernelBin,
      root,
    }))
    const hostPort = await freeLoopbackPort()
    const runArgs = [
      "run",
      "-d",
      "--name",
      containerName,
      ...drillDockerLabels(import.meta.url),
      "--init",
      "--restart",
      "no",
      "--read-only",
      "--security-opt",
      "no-new-privileges",
      "--security-opt",
      "writable-cgroups=true",
      "--security-opt",
      `seccomp=${seccompPath}`,
      "--security-opt",
      "apparmor=unconfined",
      "--cap-drop",
      "ALL",
      "--cap-add",
      "CHOWN",
      "--cap-add",
      "SETUID",
      "--cap-add",
      "SETGID",
      "--cap-add",
      "DAC_OVERRIDE",
      "--cap-add",
      "FOWNER",
      "--cap-add",
      "KILL",
      "--tmpfs",
      "/workspace:rw,nosuid,nodev,size=128m,uid=1001,gid=1001,mode=0770",
      "--tmpfs",
      "/tmp:rw,nosuid,nodev,size=128m,uid=0,gid=0,mode=1777",
      "--tmpfs",
      "/home/chariox:rw,nosuid,nodev,size=128m,uid=1001,gid=1001,mode=0700",
      "--tmpfs",
      "/home/chariox-action:rw,nosuid,nodev,size=32m,uid=1002,gid=1002,mode=0700",
      "--tmpfs",
      "/home/chariox-gateway:rw,nosuid,nodev,size=32m,uid=1003,gid=1003,mode=0700",
      "--tmpfs",
      "/run/chariox-publication-capabilities:rw,nosuid,nodev,noexec,size=1m,uid=0,gid=0,mode=0711",
      "-p",
      `127.0.0.1:${hostPort}:3000`,
      "-v",
      `${packageDir}:/publication:ro`,
      "-v",
      `${callerClaimsPath}:/run/chariox-publication-bootstrap/caller-claims.json:ro`,
      ...(builtOverlayTag ? ["-v", `${repoRoot}:/opt/chariox:ro`] : []),
      "-e",
      "CHARIOX_PUBLICATION_PACKAGE=/publication",
      "-e",
      "CHARIOX_CAPABILITY_ISOLATION_ROOT=/publication/runtime-capabilities",
      "-e",
      "CHARIOX_PUBLICATION_CALLER_CLAIMS_CONFIG_FILE=/run/chariox-publication-bootstrap/caller-claims.json",
      "-e",
      "CHARIOX_PROVIDER_DEV_STUB=1",
      "-e",
      "HOST=0.0.0.0",
      "-e",
      "PORT=3000",
      image,
      "standalone",
    ]
    await execFileAsync("docker", runArgs, { timeout: 30_000 })

    const baseUrl = `http://127.0.0.1:${hostPort}`
    const health = await waitForHealth(baseUrl, Date.now() + options.timeoutMs)
    assert.equal(health.status, "ok")
    assert.equal(health.package?.materialized, true)
    assert.equal(health.provider_readiness?.[0]?.provider, "dev-stub")
    assert.equal(health.provider_readiness?.[0]?.ready, true)

    // Verify /.well-known/chariox/publication/status enforces caller claims (401 without proof).
    const unauthStatus = await fetch(`${baseUrl}/.well-known/chariox/publication/status`)
    assert.equal(unauthStatus.status, 401, "status without caller claims must return 401")
    await unauthStatus.body?.cancel()

    // Verify kernel runs in its delegated cgroup while gateway stays outside it.
    const { stdout: cgroupCheck } = await execFileAsync("docker", [
      "exec",
      containerName,
      "node",
      "-e",
      `const fs = require("node:fs");
let kernelCgroup = "", gatewayCgroup = "";
for (const entry of fs.readdirSync("/proc")) {
  if (!/^\\d+$/.test(entry)) continue;
  try {
    const status = fs.readFileSync("/proc/" + entry + "/status", "utf8");
    const uid = status.match(/^Uid:\\s+(\\d+)/m)?.[1];
    const comm = fs.readFileSync("/proc/" + entry + "/comm", "utf8").trim();
    const cg = fs.readFileSync("/proc/" + entry + "/cgroup", "utf8").trim();
    if (uid === "1001" && comm === "chariox-kernel") kernelCgroup = cg;
    if (uid === "1003" && comm === "node") gatewayCgroup = cg;
  } catch {}
}
console.log("kernel=" + kernelCgroup);
console.log("gateway=" + gatewayCgroup);`,
    ], { timeout: 10_000 })
    assert.match(cgroupCheck, /kernel=0::\/chariox-kernel\/chariox-\d+\/kernel/)
    assert.match(cgroupCheck, /gateway=0::\//)

    // Run one real authenticated workflow turn through the gateway -> kernel -> provider.
    const invocationId = `inv-${randomUUID()}`
    const claimsToken = signCallerClaims({
      secret: callerClaimsSecret,
      deploymentId,
      environmentId,
      invocationId,
    })
    const turnResponse = await fetch(`${baseUrl}/`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json",
        "x-chariox-invocation-id": invocationId,
        "x-chariox-caller-claims": claimsToken,
      },
      body: JSON.stringify({ prompt: "Reply with ok" }),
      signal: AbortSignal.timeout(30_000),
    })
    const turnBody = await turnResponse.text()
    assert.equal(turnResponse.status, 200, `turn failed with HTTP ${turnResponse.status}: ${turnBody}`)
    const parsedTurn = JSON.parse(turnBody)
    assert.equal(parsedTurn.accepted, true, `turn was not accepted: ${turnBody}`)
    assert.equal(parsedTurn.workflow_run?.status, "Completed", `workflow run did not complete: ${turnBody}`)
    assert.equal(parsedTurn.workflow_run?.node_runs?.[0]?.status, "Completed", `node run did not complete: ${turnBody}`)

    console.log(JSON.stringify({
      ok: true,
      health_status: health.status,
      unauth_status_code: unauthStatus.status,
      cgroup_check: cgroupCheck.trim(),
      turn_status: turnResponse.status,
      workflow_run_id: parsedTurn.workflow_run.id,
      workflow_run_status: parsedTurn.workflow_run.status,
    }))
  } catch (error) {
    const logs = await execFileAsync("docker", ["logs", containerName], { timeout: 5_000 })
      .then((res) => `${res.stdout}\n${res.stderr}`)
      .catch(() => "")
    const kernelLogs = await execFileAsync("docker", [
      "exec",
      containerName,
      "sh",
      "-c",
      "tail -n 80 /home/chariox/.local/state/chariox/logs/* /home/chariox-gateway/.local/state/chariox/logs/* 2>/dev/null || true",
    ], { timeout: 5_000 })
      .then((res) => res.stdout)
      .catch(() => "")
    console.error("Container logs:\n", logs.slice(-8_000))
    if (kernelLogs.trim()) console.error("Internal logs:\n", kernelLogs.slice(-8_000))
    throw error
  } finally {
    await execFileAsync("docker", ["rm", "-f", containerName], { timeout: 15_000 }).catch(() => {})
    if (builtOverlayTag) {
      await execFileAsync("docker", ["rmi", "-f", builtOverlayTag], { timeout: 15_000 }).catch(() => {})
    }
    await rm(root, { recursive: true, force: true })
  }
}

await main()
