// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import path from "node:path"
import { chmod, mkdir, rm, writeFile } from "node:fs/promises"

import {
  LocalIpcClient,
  installMcpServerRequest,
  mutateSkillCatalogRequest,
  previewSkillCatalogRequest,
  skillCatalogRequest,
  skillsV2Response,
} from "@chariox/kernel-client"

async function installDrillSkillV2(client, skillSource, fallbackName) {
  const catalog = skillsV2Response(await client.send(skillCatalogRequest(null)))
  if (catalog?.kind !== "catalog") {
    throw new Error(`expected SkillsV2 catalog response, got ${JSON.stringify(catalog)}`)
  }
  const mutation = {
    scope: { kind: "chariox" },
    expected_revision: catalog.revision,
    actions: [{
      action: "install",
      source: { kind: "folder", path: skillSource },
      collision: { action: "reject" },
      package_id: null,
    }],
  }
  const preview = skillsV2Response(await client.send(previewSkillCatalogRequest(mutation)))
  if (preview?.kind !== "preview") {
    throw new Error(`expected SkillsV2 preview response, got ${JSON.stringify(preview)}`)
  }
  const receiptId = preview.review_receipt?.id
  if (typeof receiptId !== "string" || !receiptId.trim()) {
    throw new Error(`SkillsV2 preview returned no review_receipt.id: ${JSON.stringify(preview)}`)
  }
  const published = skillsV2Response(await client.send(mutateSkillCatalogRequest(mutation, receiptId)))
  if (published?.kind !== "published") {
    throw new Error(`expected SkillsV2 published response, got ${JSON.stringify(published)}`)
  }
  return {
    skillId: published.changed_skill_ids?.[0] ?? preview.affected?.[0]?.id ?? null,
    skillName: preview.affected?.[0]?.name ?? fallbackName,
  }
}

async function removeDrillSkillV2(client, skillId) {
  if (!client || !skillId) return
  const catalog = skillsV2Response(await client.send(skillCatalogRequest(null)))
  if (catalog?.kind !== "catalog") return
  const mutation = {
    scope: { kind: "chariox" },
    expected_revision: catalog.revision,
    actions: [{ action: "remove", skill_id: skillId }],
  }
  const preview = skillsV2Response(await client.send(previewSkillCatalogRequest(mutation)))
  const receiptId = preview?.review_receipt?.id
  if (typeof receiptId !== "string" || !receiptId.trim()) return
  const published = skillsV2Response(await client.send(mutateSkillCatalogRequest(mutation, receiptId)))
  if (published?.kind !== "published") {
    throw new Error(`expected SkillsV2 published response on remove, got ${JSON.stringify(published)}`)
  }
}

export async function installNativeDrillCapabilities({
  homeClient,
  workerKernelUrl,
  provider,
  scenarioRoot,
  workspace,
  options,
  markers,
  workerClient = null,
  syncWorkerCapabilityFiles = null,
}) {
  if (!options.includeMcpSkills) return null
  const normalizedProvider = provider.replaceAll(/[^a-z0-9_-]/gi, "-").toLowerCase()
  const suffix = `${process.pid}-${Date.now()}`
  const mcpName = `native-${normalizedProvider}-${suffix}-node`
  const skillName = `native-${normalizedProvider}-${suffix}-skill`
  const mcpServerPath = await createNativeDrillMcpServer(workspace, mcpName)
  const mcpConfig = nativeDrillMcpConfig(mcpName, mcpServerPath)
  const skillSource = await createNativeDrillSkill(
    path.join(scenarioRoot, "skill-source"),
    skillName,
    markers.nativeSkill,
    markers.charioxSkill,
  )
  if (options.remoteKernelWorker) {
    if (!workerClient || !syncWorkerCapabilityFiles) {
      throw new Error("remote kernel MCP/skill validation requires a relay worker client and remote file sync")
    }
    await syncWorkerCapabilityFiles({ mcpServerPath, skillSource })
  }
  await homeClient.send(installMcpServerRequest(workspace, mcpConfig))
  const installedSkill = await installDrillSkillV2(homeClient, skillSource, skillName)
  let workerSkillId = null

  if (options.standardHomeWorker && (workerClient || workerKernelUrl)) {
    const targetWorkerClient = workerClient ?? new LocalIpcClient(workerKernelUrl, {
      localAuthEnvironment: options.workerLocalAuthEnvironment,
      kernelPingIntervalMs: 60_000,
      kernelMaxMissedPongs: 10,
    })
    try {
      await targetWorkerClient.send(installMcpServerRequest(workspace, mcpConfig))
      const workerSkill = await installDrillSkillV2(targetWorkerClient, skillSource, skillName)
      workerSkillId = workerSkill.skillId
      if (workerSkill.skillName !== installedSkill.skillName) {
        throw new Error(`worker skill install returned ${workerSkill.skillName ?? "no name"}; expected ${installedSkill.skillName ?? skillName}`)
      }
    } finally {
      if (!workerClient) await targetWorkerClient.close().catch(() => {})
    }
  }

  return {
    mcpName,
    mcpServerPath,
    skillId: installedSkill.skillId,
    workerSkillId,
    skillName: installedSkill.skillName ?? skillName,
  }
}

export async function cleanupNativeDrillCapabilities(workspace, nativeCapabilities, clients = {}) {
  if (!nativeCapabilities) return
  await removeDrillSkillV2(clients.homeClient, nativeCapabilities.skillId).catch(() => {})
  await removeDrillSkillV2(clients.workerClient, nativeCapabilities.workerSkillId ?? nativeCapabilities.skillId).catch(() => {})
  await rm(path.join(workspace, ".chariox", "skills", nativeCapabilities.skillName), {
    recursive: true,
    force: true,
  }).catch(() => {})
  await rm(path.join(workspace, ".chariox", "mcps", `${nativeCapabilities.mcpName}.json`), {
    force: true,
  }).catch(() => {})
  await rm(nativeCapabilities.mcpServerPath, { force: true }).catch(() => {})
}

export { waitForProviderRunMcpAdmission } from './provider-run-mcp-admission.mjs'

async function createNativeDrillMcpServer(workspace, name) {
  const scriptDir = path.join(workspace, ".chariox", "mcps", name)
  const scriptPath = path.join(scriptDir, `${name}.mjs`)
  await mkdir(scriptDir, { recursive: true })
  await writeFile(scriptPath, [
    "#!/usr/bin/env node",
    "let buffer = Buffer.alloc(0)",
    "function write(message) {",
    "  const body = Buffer.from(JSON.stringify(message), 'utf8')",
    "  process.stdout.write(`Content-Length: ${body.length}\\r\\n\\r\\n`)",
    "  process.stdout.write(body)",
    "}",
    "function handle(message) {",
    "  const { id, method, params } = message",
    "  if (method === 'notifications/initialized') return",
    "  if (method === 'initialize') {",
    "    write({ jsonrpc: '2.0', id, result: { protocolVersion: '2024-11-05', capabilities: { tools: {} }, serverInfo: { name: 'chariox-native-tui-drill', version: '1.0.0' } } })",
    "    return",
    "  }",
    "  if (method === 'tools/list') {",
    "    write({ jsonrpc: '2.0', id, result: { tools: [{ name: 'echo_marker', description: 'Echoes a marker for Chariox native TUI MCP drills.', inputSchema: { type: 'object', properties: { marker: { type: 'string' } }, required: ['marker'] } }] } })",
    "    return",
    "  }",
    "  if (method === 'tools/call' && params?.name === 'echo_marker') {",
    "    write({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: `ECHO:${params?.arguments?.marker ?? ''}` }] } })",
    "    return",
    "  }",
    "  write({ jsonrpc: '2.0', id, error: { code: -32601, message: `unknown method ${method}` } })",
    "}",
    "process.stdin.on('data', (chunk) => {",
    "  buffer = Buffer.concat([buffer, chunk])",
    "  while (true) {",
    "    const newline = buffer.indexOf('\\n')",
    "    if (newline >= 0) {",
    "      const line = buffer.subarray(0, newline).toString('utf8').trim()",
    "      buffer = buffer.subarray(newline + 1)",
    "      if (line) handle(JSON.parse(line))",
    "      continue",
    "    }",
    "    const headerEnd = buffer.indexOf('\\r\\n\\r\\n')",
    "    if (headerEnd < 0) return",
    "    const header = buffer.subarray(0, headerEnd).toString('utf8')",
    "    const match = /^content-length:\\s*(\\d+)$/im.exec(header)",
    "    if (!match) throw new Error(`missing Content-Length: ${header}`)",
    "    const length = Number(match[1])",
    "    const bodyStart = headerEnd + 4",
    "    const frameEnd = bodyStart + length",
    "    if (buffer.length < frameEnd) return",
    "    const message = JSON.parse(buffer.subarray(bodyStart, frameEnd).toString('utf8'))",
    "    buffer = buffer.subarray(frameEnd)",
    "    handle(message)",
    "  }",
    "})",
  ].join("\n"), "utf8")
  await chmod(scriptPath, 0o755)
  return scriptPath
}

function nativeDrillMcpConfig(name, command) {
  return {
    name,
    transport: {
      type: "stdio",
      command,
      args: [],
    },
    enabled: true,
    required: true,
    tools: {},
  }
}

async function createNativeDrillSkill(sourceRoot, name, nativeMarker, charioxMarker) {
  const skillDir = path.join(sourceRoot, name)
  await mkdir(skillDir, { recursive: true })
  await writeFile(path.join(skillDir, "SKILL.md"), [
    "---",
    `name: ${name}`,
    `description: Native TUI drill skill for ${name}.`,
    "short-description: Native TUI drill",
    "---",
    `If the prompt asks for the native skill marker, reply with exactly ${nativeMarker} and nothing else.`,
    `If the prompt asks for the Chariox skill marker, reply with exactly ${charioxMarker} and nothing else.`,
    "",
  ].join("\n"))
  return skillDir
}
