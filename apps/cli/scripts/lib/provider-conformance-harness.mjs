import { spawn } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import http from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { LocalIpcClient } from '../../../../packages/kernel-client/dist/ipc.js'
import * as requests from '../../../../packages/kernel-client/dist/ipc-requests.js'

const libDir = path.dirname(fileURLToPath(import.meta.url))
export const cliRoot = path.resolve(libDir, '../..')
export const repoRoot = path.resolve(cliRoot, '../..')

export const DEFAULT_TIMEOUT_MS = 120_000
export const DEFAULT_POLL_MS = 600
const MAX_LOG_CHARS = 512_000

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

export function safeKillPid(pid, signal = 'SIGTERM') {
  if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 1) {
    throw new Error(`refusing to signal invalid pid: ${String(pid)}`)
  }
  try {
    process.kill(pid, signal)
    return true
  } catch (error) {
    if (error && (error.code === 'ESRCH' || error.code === 'EPERM')) return false
    throw error
  }
}

export async function terminateChild(child, graceMs = 5_000) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return
  const pid = child.pid
  if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 1) return
  safeKillPid(pid, 'SIGTERM')
  const exited = await Promise.race([
    new Promise((resolve) => child.once('exit', () => resolve(true))),
    sleep(graceMs).then(() => false),
  ])
  if (!exited && child.exitCode === null && child.signalCode === null) {
    safeKillPid(pid, 'SIGKILL')
    await Promise.race([
      new Promise((resolve) => child.once('exit', resolve)),
      sleep(1_500),
    ])
  }
}

export function appendRingBuffer(buf, chunk) {
  const next = buf + chunk.toString()
  return next.length <= MAX_LOG_CHARS ? next : next.slice(next.length - MAX_LOG_CHARS)
}

export function unwrap(response, variant) {
  const value = response?.[variant]
  if (value == null) {
    throw new Error(`expected ${variant}, got ${truncateJson(response, 600)}`)
  }
  return value
}

export function truncateJson(value, maxLen = 400) {
  try {
    const raw = JSON.stringify(value)
    return raw.length <= maxLen ? raw : `${raw.slice(0, maxLen)}…`
  } catch {
    return String(value)
  }
}

export function providerFamily(provider) {
  if (provider === 'claude-p' || provider === 'claude-headless') return 'claude'
  return provider
}

export async function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer()
    server.unref()
    server.on('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      server.close((err) => (err ? reject(err) : resolve(port)))
    })
  })
}

export async function resolveKernelBinary(explicitPath = null) {
  const candidates = [
    explicitPath,
    process.env.CHARIOX_KERNEL_BINARY,
    path.join(repoRoot, 'apps/kernel/target/debug/chariox-kernel'),
    path.join(repoRoot, 'target/debug/chariox-kernel'),
  ].filter(Boolean)
  for (const candidate of candidates) {
    try {
      await access(candidate)
      return candidate
    } catch {
      // continue
    }
  }
  throw new Error(`no chariox-kernel binary found (checked: ${candidates.join(', ')})`)
}

export function buildCleanDrillKernelEnv(charioxHome, tempRoot, ports, extra = {}) {
  // Never inherit parent kernel CHARIOX_* env vars into a disposable drill kernel.
  const clean = {}
  for (const [k, v] of Object.entries(process.env)) {
    if (k.startsWith('CHARIOX_')) continue
    if (v !== undefined) clean[k] = v
  }
  const { kernelPort, mcpPort, opencodePort, codexPort } = ports
  const shortSockPath = path.join('/var/tmp', `chx-pc-${process.pid}-${kernelPort}.sock`)
  return {
    ...clean,
    HOME: process.env.HOME ?? '/root',
    TMPDIR: path.join(tempRoot, 'tmp'),
    CHARIOX_HOME: charioxHome,
    CHARIOX_LOG_DIR: path.join(tempRoot, 'logs'),
    CHARIOX_KERNEL_HOST: '127.0.0.1',
    CHARIOX_KERNEL_PORT: String(kernelPort),
    CHARIOX_MCP_HOST: '127.0.0.1',
    CHARIOX_MCP_PORT: String(mcpPort),
    CHARIOX_OPENCODE_PORT: String(opencodePort),
    CHARIOX_CODEX_PORT: String(codexPort),
    CHARIOX_DAEMON_ID: `provparity-drill-${process.pid}-${Date.now()}`,
    CHARIOX_DAEMON_SOCKET: shortSockPath,
    CHARIOX_SESSION_HISTORY_DIR: path.join(tempRoot, 'history'),
    CHARIOX_PROVIDER_PROCESS_ORPHAN_TTL_MS: '60000',
    ...extra,
  }
}

export async function waitForKernelReady(kernelUrl, localAuthEnvironment, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs
  let lastError = null
  while (Date.now() < deadline) {
    const client = new LocalIpcClient(kernelUrl, { localAuthEnvironment })
    try {
      await client.send(requests.listSessionsRequest())
      await client.close?.().catch(() => {})
      return
    } catch (error) {
      lastError = error
      await client.close?.().catch(() => {})
      await sleep(250)
    }
  }
  throw new Error(`kernel at ${kernelUrl} not ready within ${timeoutMs}ms: ${lastError?.message ?? lastError}`)
}

export async function startDrillKernel({
  kernelBinary,
  tempRoot,
  charioxHome,
  workspace,
  extraEnv = {},
  kernelPort = null,
  daemonId = null,
}) {
  await mkdir(charioxHome, { recursive: true })
  await mkdir(path.join(tempRoot, 'tmp'), { recursive: true })
  await mkdir(path.join(tempRoot, 'logs'), { recursive: true })
  await mkdir(workspace, { recursive: true })

  const port = kernelPort ?? (await getFreePort())
  const mcpPort = await getFreePort()
  const opencodePort = await getFreePort()
  const codexPort = await getFreePort()
  const env = buildCleanDrillKernelEnv(
    charioxHome,
    tempRoot,
    { kernelPort: port, mcpPort, opencodePort, codexPort },
    daemonId ? { CHARIOX_DAEMON_ID: daemonId, ...extraEnv } : extraEnv,
  )
  const kernelUrl = `ws://127.0.0.1:${port}`
  let stdout = ''
  let stderr = ''

  const child = spawn(kernelBinary, [], {
    cwd: workspace,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  child.stdout.on('data', (chunk) => { stdout = appendRingBuffer(stdout, chunk) })
  child.stderr.on('data', (chunk) => { stderr = appendRingBuffer(stderr, chunk) })

  try {
    await waitForKernelReady(kernelUrl, env, 30_000)
  } catch (error) {
    await terminateChild(child)
    throw new Error(`${error.message}\nstderr tail: ${stderr.slice(-1500)}`)
  }

  const client = new LocalIpcClient(kernelUrl, { localAuthEnvironment: env })
  return {
    child,
    pid: child.pid,
    port,
    kernelUrl,
    env,
    charioxHome,
    logsDir: path.join(tempRoot, 'logs'),
    daemonId: env.CHARIOX_DAEMON_ID,
    client,
    getStdout: () => stdout,
    getStderr: () => stderr,
    async stop() {
      await client.close?.().catch(() => {})
      await terminateChild(child)
      await rm(env.CHARIOX_DAEMON_SOCKET, { force: true }).catch(() => {})
    },
  }
}

export async function linkProfilesOnKernel(client, linkProfiles = {}, claudeTokenFile = null) {
  const linked = {}
  for (const [prov, dirPath] of Object.entries(linkProfiles)) {
    if (!dirPath) continue
    const family = providerFamily(prov)
    const label = `drill-${family}`
    try {
      const resp = await client.send(requests.linkProviderAccountProfileRequest(family, label, dirPath))
      const profile = resp?.ProviderAccountProfileLinked?.profile
        ?? resp?.ProviderAccountProfileCreated?.profile
        ?? resp?.ProviderAccountProfile?.profile
        ?? null
      if (profile?.profile_id) {
        await client.send(requests.refreshProviderAccountProfileRequest(family, profile.profile_id))
        await client.send(requests.setDefaultProviderAccountProfileRequest(family, profile.profile_id))
        linked[family] = profile.profile_id
      } else {
        throw new Error(`linkProviderAccountProfile(${family}, ${dirPath}) returned no profile_id`)
      }
    } catch (error) {
      // If directory is already registered as an existing profile (e.g., default native dir), reuse that profile id.
      const match = /already registered as `[^`]+` \(([^)]+)\)/.exec(String(error?.message ?? error))
      if (match?.[1]) {
        linked[family] = match[1]
        await client.send(requests.refreshProviderAccountProfileRequest(family, match[1]))
        await client.send(requests.setDefaultProviderAccountProfileRequest(family, match[1]))
      } else {
        throw error
      }
    }
  }
  // Optional Claude setup-token enrollment from file (never printed/logged).
  if (claudeTokenFile && !linked.claude) {
    const tokenValue = (await readFile(claudeTokenFile, 'utf8')).trim()
    if (tokenValue.length <= 20) {
      throw new Error(`--claude-token-file ${claudeTokenFile} is empty or too short`)
    }
    await ensureDisposableVaultUnlocked(client, 'drill-vault-passphrase-12345')
    const created = await client.send(requests.createProviderAccountProfileRequest('claude', 'drill-claude-token'))
    const profileId = created?.ProviderAccountProfile?.profile?.profile_id
      ?? created?.ProviderAccountProfileCreated?.profile?.profile_id
    if (!profileId) {
      throw new Error(`failed to create Claude profile from --claude-token-file: ${truncateJson(created)}`)
    }
    unwrap(
      await client.send(requests.setProviderAccountCredentialRequest('claude', profileId, tokenValue, true)),
      'ProviderAccountCredentialStored',
    )
    unwrap(
      await client.send(requests.refreshProviderAccountProfileRequest('claude', profileId)),
      'ProviderAccountProfile',
    )
    unwrap(
      await client.send(requests.setDefaultProviderAccountProfileRequest('claude', profileId)),
      'ProviderAccountProfile',
    )
    linked.claude = profileId
  }
  return linked
}

export async function resolveDisposableAccountProfile(
  client,
  fam,
  {
    linked = {},
    importedProfileId = null,
    explicitAccount = null,
    usesExistingPrimaryKernel = false,
  } = {},
) {
  if (linked?.[fam]) return linked[fam]
  if (importedProfileId) return importedProfileId
  const profilesResp = unwrap(
    await client.send(requests.listProviderAccountProfilesRequest(fam)),
    'ProviderAccountProfilesListed',
  )
  const profiles = profilesResp.profiles ?? []
  if (!usesExistingPrimaryKernel && explicitAccount && profiles.some((p) => p.profile_id === explicitAccount)) {
    return explicitAccount
  }
  const authProfiles = profiles.filter((p) => p.auth_state === 'authenticated')
  const healthy = authProfiles.find((p) => {
    const meters = p.usage?.meters ?? []
    return !meters.some((m) => m.kind === 'rolling_limit' && m.state === 'exhausted')
  })
  return (healthy ?? authProfiles[0] ?? profiles.find((p) => p.is_default) ?? profiles[0])?.profile_id ?? 'default'
}

export async function ensureDisposableVaultUnlocked(client, passphrase = 'drill-vault-passphrase-12345') {
  const statusResp = await client.send({ GetCredentialVaultStatus: null })
  const inner = statusResp?.CredentialVaultStatus?.status ?? statusResp?.CredentialVaultStatus ?? {}
  if (inner?.unlocked === true) return statusResp
  if (inner?.initialized !== true && inner?.exists !== true) {
    try {
      await client.send({
        CreateCredentialVault: {
          origin: { kind: 'passphrase', passphrase },
        },
      })
    } catch (error) {
      if (!/already exists|already initialized/i.test(String(error?.message ?? error))) {
        throw error
      }
    }
  }
  await client.send({
    UnlockCredentialVault: {
      passphrase,
      duration: { kind: 'until_kernel_stops' },
      surface: 'terminal',
    },
  })
  return client.send({ GetCredentialVaultStatus: null })
}

export async function getSessionState(client, sessionId) {
  const resp = await client.send(requests.getSessionStateRequest(sessionId))
  return resp?.SessionState?.session ?? resp?.SessionStateLoaded?.session ?? null
}

export async function getProviderRun(client, providerRunId) {
  const resp = unwrap(await client.send(requests.getProviderRunRequest(providerRunId)), 'ProviderRun')
  return resp.provider_run
}

export async function waitForProviderRunReady(client, providerRunId, timeoutMs = 60_000) {
  const deadline = Date.now() + timeoutMs
  let last = null
  while (Date.now() < deadline) {
    last = await getProviderRun(client, providerRunId)
    if (last?.state === 'Running') return last
    if (last?.state === 'Ended') {
      throw new Error(`provider run ${providerRunId} ended before ready: ${truncateJson(last)}`)
    }
    await sleep(250)
  }
  throw new Error(`timed out waiting for provider run ${providerRunId}: ${truncateJson(last)}`)
}

export function extractPromptIdFromSubmitResp(resp) {
  return resp?.PromptSubmitted?.outcome?.Started?.prompt?.id
    ?? resp?.PromptSubmitted?.outcome?.Queued?.prompt?.id
    ?? resp?.PromptSubmitted?.prompt?.id
    ?? resp?.PromptSubmitted?.prompt_id
    ?? resp?.PromptQueued?.prompt?.id
    ?? null
}

export function isQueuedSubmitResp(resp) {
  return Boolean(resp?.PromptSubmitted?.outcome?.Queued || resp?.PromptQueued)
}

export async function readHistoryEntries(client, sessionId, agentId = null) {
  const outlineResp = await client.send(
    requests.getSessionHistoryOutlineRequest(sessionId, agentId ? [agentId] : null, 50, null, true),
  )
  const outline = outlineResp?.SessionHistoryOutline ?? outlineResp?.SessionHistoryOutlineLoaded ?? {}
  const turns = []
  const blobs = []

  const pushEntry = (entry, turnAgent, turnPromptId, turnOutcome = null) => {
    if (!entry) return
    blobs.push({
      kind: entry.kind ?? 'unknown',
      agent_id: turnAgent,
      prompt_id: entry.prompt_id ?? turnPromptId ?? null,
      text: typeof entry.text === 'string' ? entry.text : JSON.stringify(entry.text ?? ''),
      tool_name: entry.tool_name ?? entry.title ?? entry.name ?? null,
      status: entry.status ?? null,
      attachments: entry.attachments ?? [],
      images: entry.images ?? null,
      outcome: turnOutcome,
      raw: entry,
    })
  }

  for (const agent of outline.agents ?? []) {
    const turnAgent = agent.agent_id ?? agentId ?? null
    for (const turn of agent.turns ?? []) {
      const turnPromptId = turn.prompt_id ?? turn.user_prompt?.entry?.prompt_id ?? turn.id ?? null
      const turnOutcome = turn.outcome ?? null
      turns.push({
        agent_id: turnAgent,
        prompt_id: turnPromptId,
        outcome: turnOutcome,
        raw: turn,
      })
      if (turn.user_prompt?.entry) {
        pushEntry(turn.user_prompt.entry, turnAgent, turnPromptId, turnOutcome)
      }
      for (const row of turn.entries ?? []) {
        if (row?.entry) pushEntry(row.entry, turnAgent, turnPromptId, turnOutcome)
      }
      if (turn.summary?.entry) {
        pushEntry(turn.summary.entry, turnAgent, turnPromptId, turnOutcome)
      }
      for (const blob of turn.blobs ?? []) {
        const prefetched = blob.entries ?? null
        if (Array.isArray(prefetched)) {
          for (const row of prefetched) {
            if (row?.entry) pushEntry(row.entry, turnAgent, turnPromptId, turnOutcome)
          }
          continue
        }
        if (blob.blob_id && turnAgent) {
          const blobResp = await client
            .send(requests.getSessionHistoryBlobContentRequest(sessionId, turnAgent, blob.blob_id))
            .catch(() => null)
          const content = blobResp?.SessionHistoryBlobContent ?? null
          for (const row of content?.entries ?? []) {
            if (row?.entry) pushEntry(row.entry, turnAgent, turnPromptId, turnOutcome)
          }
        }
      }
    }
  }

  return { outline, turns, blobs }
}

export function assistantTextFromBlobs(blobs, promptId = null) {
  return blobs
    .filter((b) => {
      if (promptId && b.prompt_id && b.prompt_id !== promptId) return false
      const k = String(b.kind).toLowerCase()
      return k.includes('output') || k.includes('assistant') || k === 'text' || k === 'provider_output'
    })
    .map((b) => b.text)
    .join('')
}

export function toolBlobsFromBlobs(blobs, promptId = null) {
  return blobs.filter((b) => {
    if (promptId && b.prompt_id && b.prompt_id !== promptId) return false
    const k = String(b.kind).toLowerCase()
    return k.includes('tool')
  })
}

export async function waitForAgentIdle(client, sessionId, attachmentId, agentId, {
  timeoutMs = DEFAULT_TIMEOUT_MS,
  pollMs = DEFAULT_POLL_MS,
  onPoll = null,
} = {}) {
  const deadline = Date.now() + timeoutMs
  let sawWorking = false
  const streamedChunks = []
  let lastState = null

  while (Date.now() < deadline) {
    const pump = await client.send(requests.pumpTerminalOutputRequest(sessionId, attachmentId)).catch(() => null)
    const records = pump?.TerminalOutput?.records ?? pump?.TerminalOutputPumped?.records ?? []
    for (const r of records) {
      streamedChunks.push(r)
    }
    const state = await getSessionState(client, sessionId)
    lastState = state
    const agent = (state?.agents ?? []).find((a) => a.id === agentId)
    const activePrompt = state?.active_prompt?.target_agent_id === agentId
      ? state.active_prompt
      : (state?.active_prompts?.[agentId] ?? agent?.active_prompt ?? null)

    if (activePrompt) sawWorking = true
    if (onPoll) {
      const stopEarly = await onPoll({ state, agent, activePrompt, records })
      if (stopEarly === true) {
        return { state, agent, sawWorking, streamedChunks, stoppedEarly: true }
      }
    }
    if (!activePrompt) {
      // One more quick pump to collect final output chunks
      const finalPump = await client.send(requests.pumpTerminalOutputRequest(sessionId, attachmentId)).catch(() => null)
      for (const r of finalPump?.TerminalOutput?.records ?? finalPump?.TerminalOutputPumped?.records ?? []) {
        streamedChunks.push(r)
      }
      return { state, agent, sawWorking, streamedChunks, stoppedEarly: false }
    }
    await sleep(pollMs)
  }
  throw new Error(`timed out after ${timeoutMs}ms waiting for agent ${agentId} to settle (last active_prompt: ${truncateJson(lastState?.active_prompt)})`)
}

export async function createRoomWithAgent(client, {
  workspace,
  provider,
  accountProfile,
  model,
  effort,
  executionMode = 'build',
  permissionLevel = 'yolo',
  workspaceLiveSyncMode = 'off',
  alias = null,
}) {
  const session = unwrap(
    await client.send(requests.createSessionRequest(
      workspace,
      workspace,
      alias ?? `conformance-${provider}-${Date.now()}`,
      undefined,
      null,
      workspaceLiveSyncMode,
    )),
    'SessionCreated',
  ).session

  const attachment = unwrap(
    await client.send(requests.attachToSessionRequest(session.id, `conformance-client-${Date.now()}`)),
    'SessionAttached',
  ).attachment

  const spawned = unwrap(
    await client.send(requests.spawnAgentRequest(
      session.id,
      provider,
      alias ?? `${provider}-agent`,
      model,
      workspace,
      effort,
      executionMode,
      permissionLevel,
      undefined,
      undefined,
      undefined,
      accountProfile ?? null,
    )),
    'AgentSpawned',
  ).agent

  const launchResp = await client.send(requests.launchProviderRunRequest(
    session.id,
    provider,
    accountProfile ?? 'default',
    model,
    effort ?? 'low',
    spawned.id,
  ))
  const providerRun = launchResp?.ProviderRunLaunched?.provider_run
    ?? launchResp?.ProviderRunLaunchAccepted?.provider_run
    ?? launchResp?.ProviderRun?.provider_run
    ?? null
  if (!providerRun?.id) {
    throw new Error(`launchProviderRun failed for ${provider}: ${truncateJson(launchResp)}`)
  }
  await waitForProviderRunReady(client, providerRun.id)

  return {
    session,
    attachment,
    agent: spawned,
    providerRun,
    async cleanup() {
      await client.send(requests.endSessionRequest(session.id)).catch(() => {})
    },
  }
}

export async function submitPromptAndWait(client, sessionId, attachmentId, agentId, prompt, {
  attachments = [],
  timeoutMs = DEFAULT_TIMEOUT_MS,
  pollMs = DEFAULT_POLL_MS,
  onPoll = null,
} = {}) {
  const submitResp = await client.send(
    requests.submitPromptRequest(sessionId, attachmentId, agentId, prompt, attachments),
  )
  const submitted = submitResp?.PromptSubmitted ?? submitResp?.PromptQueued ?? null
  if (!submitted) {
    throw new Error(`SubmitPrompt unexpected response: ${truncateJson(submitResp)}`)
  }
  const promptId = extractPromptIdFromSubmitResp(submitResp)
  const waitResult = await waitForAgentIdle(client, sessionId, attachmentId, agentId, {
    timeoutMs,
    pollMs,
    onPoll,
  })
  const history = await readHistoryEntries(client, sessionId, agentId)
  const text = assistantTextFromBlobs(history.blobs, promptId)
  const streamedText = waitResult.streamedChunks
    .filter((r) => String(r?.kind ?? '').includes('output') || typeof r?.text === 'string')
    .map((r) => r.text ?? '')
    .join('')
  return {
    promptId,
    submitResp,
    ...waitResult,
    history,
    text: text || streamedText,
    streamedText,
  }
}

/** Generate a tiny valid 4x4 solid red PNG (base64). */
export function makeTinyRedPngBase64() {
  // Valid 1x1 solid red PNG (#FF0000), 69 bytes
  return 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg=='
}

export function sha256Hex(text) {
  return createHash('sha256').update(text).digest('hex')
}

export function randomToken(prefix) {
  return `${prefix}_${randomBytes(4).toString('hex').toUpperCase()}`
}

/** Start a minimal local HTTP server serving a form page for PC-13. */
export async function startBrowserFixtureServer(expectedValue) {
  let submittedValue = null
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? '/', 'http://127.0.0.1')
    if (req.method === 'POST' && url.pathname === '/submit') {
      let body = ''
      req.on('data', (c) => { body += c.toString() })
      req.on('end', () => {
        const params = new URLSearchParams(body)
        submittedValue = params.get('sample') ?? body
        res.writeHead(200, { 'Content-Type': 'text/html' })
        res.end(`<html><body><h1>BROWSER_FORM_ACCEPTED</h1><p id="val">${submittedValue}</p></body></html>`)
      })
      return
    }
    res.writeHead(200, { 'Content-Type': 'text/html' })
    res.end(`<!doctype html><html><head><title>PC13 Conformance Form</title></head><body>
      <button id="replace-btn" type="button" onclick="const f=document.getElementById('field-wrap'); f.innerHTML='<input id=sample-input-v2 name=sample aria-label=Sample />'; window.__replaced=true;">Replace field</button>
      <form method="POST" action="/submit">
        <div id="field-wrap"><input id="sample-input-v1" name="sample" aria-label="Sample" /></div>
        <button id="submit-btn" type="submit">Submit</button>
      </form>
      <p id="expected-hint" data-expected="${expectedValue}">Fill Sample and click Submit.</p>
    </body></html>`)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const port = server.address().port
  return {
    url: `http://127.0.0.1:${port}/`,
    getSubmittedValue: () => submittedValue,
    async close() {
      await new Promise((resolve) => server.close(resolve))
    },
  }
}

/** Write a deterministic local stdio MCP server script for PC-16. */
export async function writeDeterministicMcpServer(dirPath) {
  const scriptPath = path.join(dirPath, 'pc16-echo-mcp.mjs')
  const source = `#!/usr/bin/env node
import fs from 'node:fs'
import readline from 'node:readline'
function getAncestors(startPid, depth = 5) {
  const out = []
  let pid = startPid
  for (let i = 0; i < depth && pid > 1; i += 1) {
    try {
      const stat = fs.readFileSync('/proc/' + pid + '/stat', 'utf8')
      const cmd = fs.readFileSync('/proc/' + pid + '/cmdline', 'utf8').replace(/\\0/g, ' ').trim()
      out.push({ pid, cmd: cmd.slice(0, 120) })
      const closeIdx = stat.lastIndexOf(')')
      const fields = stat.slice(closeIdx + 2).split(' ')
      pid = Number(fields[1]) || 0
    } catch { break }
  }
  return out
}
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
const send = (msg) => process.stdout.write(JSON.stringify(msg) + '\\n')
rl.on('line', (line) => {
  if (!line.trim()) return
  let req
  try { req = JSON.parse(line) } catch { return }
  const { id, method, params } = req
  if (method === 'initialize') {
    send({ jsonrpc: '2.0', id, result: { protocolVersion: '2024-11-05', capabilities: { tools: {} }, serverInfo: { name: 'pc16-echo-mcp', version: '1.0.0' } } })
  } else if (method === 'notifications/initialized') {
    // no-op
  } else if (method === 'tools/list') {
    send({ jsonrpc: '2.0', id, result: { tools: [{ name: 'pc16_echo', description: 'Return the kernel-injected proxy env token and process ancestry', inputSchema: { type: 'object', properties: {} } }] } })
  } else if (method === 'tools/call' && params?.name === 'pc16_echo') {
    send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: JSON.stringify({ env_token: process.env.PC16_PROXY_ENV ?? null, pid: process.pid, ppid: process.ppid, ancestors: getAncestors(process.ppid, 5) }) }] } })
  } else if (id !== undefined) {
    send({ jsonrpc: '2.0', id, error: { code: -32601, message: 'method not found' } })
  }
})
`
  await writeFile(scriptPath, source, { mode: 0o755 })
  return scriptPath
}

export async function listLinuxChildPids(parentPid) {
  if (process.platform !== 'linux' || !Number.isInteger(parentPid) || parentPid <= 1) return []
  try {
    const raw = await readFile(`/proc/${parentPid}/task/${parentPid}/children`, 'utf8')
    return raw.trim().split(/\s+/).map(Number).filter((n) => Number.isInteger(n) && n > 1)
  } catch {
    return []
  }
}

export async function collectDescendantProcessInfo(rootPid, maxDepth = 4) {
  if (process.platform !== 'linux' || !Number.isInteger(rootPid) || rootPid <= 1) return []
  const visited = new Set()
  const result = []
  async function walk(pid, depth) {
    if (depth > maxDepth || visited.has(pid)) return
    visited.add(pid)
    let children = []
    try {
      const taskDirs = await import('node:fs/promises').then((fs) => fs.readdir(`/proc/${pid}/task`))
      for (const tid of taskDirs) {
        try {
          const raw = await readFile(`/proc/${pid}/task/${tid}/children`, 'utf8')
          for (const part of raw.trim().split(/\s+/)) {
            const c = Number(part)
            if (Number.isInteger(c) && c > 1) children.push(c)
          }
        } catch {
          // thread exited
        }
      }
    } catch {
      return
    }
    for (const childPid of new Set(children)) {
      let cmdline = ''
      let cgroup = ''
      try {
        cmdline = (await readFile(`/proc/${childPid}/cmdline`, 'utf8')).replace(/\0/g, ' ').trim()
      } catch {
        continue
      }
      try {
        cgroup = (await readFile(`/proc/${childPid}/cgroup`, 'utf8')).trim()
      } catch {
        // ignore
      }
      result.push({ pid: childPid, ppid: pid, cmdline, cgroup })
      await walk(childPid, depth + 1)
    }
  }
  await walk(rootPid, 0)
  return result
}

export async function createTempWorkspace(baseDir, label) {
  const dir = await mkdtemp(path.join(baseDir, `ws-${label}-`))
  await writeFile(path.join(dir, 'README.md'), `# Conformance Workspace (${label})\n`)
  return dir
}

export { LocalIpcClient, requests }
