#!/usr/bin/env node
import { spawn } from 'node:child_process'
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { LocalIpcClient } from '../../../packages/kernel-client/dist/ipc.js'
import * as requests from '../../../packages/kernel-client/dist/ipc-requests.js'

const scriptDir = path.dirname(fileURLToPath(import.meta.url))
const cliRoot = path.resolve(scriptDir, '..')
const repoRoot = path.resolve(cliRoot, '..', '..')

const DEFAULT_TIMEOUT_MS = 180_000
const DEFAULT_POLL_MS = 1_000
const SCENARIOS = new Set(['all', 'catalog', 'echo', 'selection', 'resume', 'attachment', 'tool', 'permission', 'abort'])
const MAX_LOG_CHARS = 128_000

function parseArgs(argv) {
  const options = {
    kernel: null,
    workspace: null,
    worktree: null,
    model: null,
    effort: null,
    scenario: 'all',
    timeoutMs: DEFAULT_TIMEOUT_MS,
    pollMs: DEFAULT_POLL_MS,
    spawnDaemon: true,
    keepTemp: false,
  }
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '--kernel') options.kernel = argv[++index]
    else if (arg === '--workspace') options.workspace = argv[++index]
    else if (arg === '--worktree') options.worktree = argv[++index]
    else if (arg === '--model') options.model = argv[++index]
    else if (arg === '--effort') options.effort = argv[++index]
    else if (arg === '--scenario') {
      options.scenario = argv[++index]
      if (!SCENARIOS.has(options.scenario)) throw new Error(`unknown scenario: ${options.scenario}`)
    } else if (arg === '--timeout-ms') options.timeoutMs = Number(argv[++index])
    else if (arg === '--poll-ms') options.pollMs = Number(argv[++index])
    else if (arg === '--no-spawn-daemon') options.spawnDaemon = false
    else if (arg === '--keep-temp') options.keepTemp = true
    else if (arg === '--help' || arg === '-h') options.help = true
    else throw new Error(`unknown argument: ${arg}`)
  }
  return options
}

function printHelp() {
  console.log([
    'Usage: node apps/cli/scripts/live-antigravity-provider-drill.mjs [options]',
    '',
    'Exercises the live Antigravity ACP provider through chariox-kernel:',
    'dynamic model/variant catalog discovery, auth status, prompt streaming,',
    'protocol v1017 antigravity_session_id resume state, mid-session model/variant',
    'switching, attachment/tool/permission/abort flows, and ACP session resume.',
    '',
    'Options:',
    '  --scenario all|catalog|echo|selection|resume|attachment|tool|permission|abort',
    '  --model <model-id>        Override dynamically discovered model',
    '  --effort <variant>        Override dynamically discovered thinking effort',
    `  --timeout-ms ${DEFAULT_TIMEOUT_MS}`,
    '  --kernel ws://127.0.0.1:44120/kernel',
    '  --no-spawn-daemon',
    '  --keep-temp',
  ].join('\n'))
}

function log(name, details) {
  if (details === undefined) console.log(`[antigravity-provider-drill] ${name}`)
  else console.log(`[antigravity-provider-drill] ${name}`, JSON.stringify(details))
}

function appendOutput(buffer, chunk) {
  const next = buffer + chunk.toString()
  return next.length <= MAX_LOG_CHARS ? next : next.slice(next.length - MAX_LOG_CHARS)
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

function unwrap(response, variant) {
  const value = response?.[variant]
  if (value == null) throw new Error(`expected ${variant}, got ${JSON.stringify(response)}`)
  return value
}

async function resolveKernelBinary() {
  const candidates = [
    path.join(repoRoot, 'apps/kernel/target/debug/chariox-kernel'),
    path.join(repoRoot, 'target/debug/chariox-kernel'),
  ]
  for (const binary of candidates) {
    try {
      await access(binary)
      return binary
    } catch {
      // try next candidate
    }
  }
  throw new Error(
    `missing built kernel binary in ${candidates.join(' or ')}; run cargo build --manifest-path apps/kernel/Cargo.toml --bin chariox-kernel first`,
  )
}

async function waitForKernel(kernelUrl, localAuthEnvironment) {
  const deadline = Date.now() + 25_000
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
  throw new Error(`kernel did not become ready: ${lastError?.message ?? lastError}`)
}

async function getProviderRun(client, providerRunId) {
  const response = unwrap(
    await client.send(requests.getProviderRunRequest(providerRunId)),
    'ProviderRun',
  )
  return response.provider_run
}

async function waitForProviderRunReady(client, providerRunId, timeoutMs) {
  const deadline = Date.now() + Math.min(timeoutMs, 60_000)
  let lastRun = null
  while (Date.now() < deadline) {
    lastRun = await getProviderRun(client, providerRunId)
    if (lastRun?.state === 'Running') return lastRun
    if (lastRun?.state === 'Ended') {
      throw new Error(`provider run ended before ready: ${JSON.stringify(lastRun)}`)
    }
    await sleep(250)
  }
  throw new Error(`timed out waiting for provider run ${providerRunId}: ${JSON.stringify(lastRun)}`)
}

async function waitForNoActivePrompt(client, sessionId, attachmentId, timeoutMs, pollMs) {
  const deadline = Date.now() + timeoutMs
  let lastState = null
  while (Date.now() < deadline) {
    await client.send(requests.pumpTerminalOutputRequest(sessionId, attachmentId)).catch(() => {})
    const stateResponse = await client.send(requests.getSessionStateRequest(sessionId))
    lastState = stateResponse.SessionState?.session ?? stateResponse.SessionStateLoaded?.session ?? null
    if (!lastState?.active_prompt) return lastState
    await sleep(pollMs)
  }
  throw new Error(`timed out waiting for active prompt to clear\n${JSON.stringify(lastState)}`)
}

async function readSessionHistoryEntries(client, sessionId, session) {
  const agentIds = Array.isArray(session?.agents)
    ? session.agents.map((agent) => agent?.id).filter(Boolean)
    : null
  const outline = unwrap(
    await client.send(requests.getSessionHistoryOutlineRequest(sessionId, agentIds, 16)),
    'SessionHistoryOutline',
  )
  const entries = []
  for (const agent of outline.agents ?? []) {
    for (const turn of agent.turns ?? []) {
      if (turn.user_prompt?.entry) entries.push(turn.user_prompt.entry)
      for (const row of turn.entries ?? []) {
        if (row?.entry) entries.push(row.entry)
      }
      if (turn.summary?.entry) entries.push(turn.summary.entry)
      for (const blob of turn.blobs ?? []) {
        const blobContent = unwrap(
          await client.send(requests.getSessionHistoryBlobContentRequest(sessionId, agent.agent_id, blob.blob_id)),
          'SessionHistoryBlobContent',
        )
        for (const row of blobContent.entries ?? []) {
          if (row?.entry) entries.push(row.entry)
        }
      }
    }
  }
  return entries
}

function providerOutputContainsMarker(entries, marker) {
  const joined = entries
    .filter((entry) => entry?.kind === 'provider_output' && typeof entry.text === 'string')
    .map((entry) => entry.text)
    .join('')
  return joined.includes(marker)
}

async function waitForMarker(client, sessionId, attachmentId, expected, timeoutMs, pollMs) {
  const deadline = Date.now() + timeoutMs
  let lastProviderText = ''
  let lastState = null
  while (Date.now() < deadline) {
    await client.send(requests.pumpTerminalOutputRequest(sessionId, attachmentId)).catch(() => {})
    const stateResponse = await client.send(requests.getSessionStateRequest(sessionId))
    lastState = stateResponse.SessionState?.session ?? stateResponse.SessionStateLoaded?.session ?? null
    const entries = await readSessionHistoryEntries(client, sessionId, lastState)
    lastProviderText = entries
      .filter((entry) => entry?.kind === 'provider_output' && typeof entry.text === 'string')
      .map((entry) => entry.text)
      .join('')
    if (!lastState?.active_prompt && providerOutputContainsMarker(entries, expected)) {
      return { entries, providerText: lastProviderText }
    }
    await sleep(pollMs)
  }
  throw new Error(
    `timed out waiting for Antigravity output marker ${expected}\nlastState=${JSON.stringify(lastState)}\nproviderOutput=${lastProviderText.slice(-4000)}`,
  )
}

async function submitAndWaitForMarker(client, sessionId, attachmentId, prompt, expected, options, attachments = []) {
  await client.send(requests.submitPromptRequest(
    sessionId,
    attachmentId,
    null,
    prompt,
    attachments,
  ))
  return waitForMarker(client, sessionId, attachmentId, expected, options.timeoutMs, options.pollMs)
}

async function terminateChild(child, signal = 'SIGTERM') {
  if (!child || child.exitCode != null) return
  child.kill(signal)
  await Promise.race([new Promise((resolve) => child.once('exit', resolve)), sleep(5000)])
  if (child.exitCode == null) {
    child.kill('SIGKILL')
    await Promise.race([new Promise((resolve) => child.once('exit', resolve)), sleep(1000)])
  }
}

function pickFastModelAndVariants(catalogProvider, overrideModel, overrideEffort) {
  const modelsMap = catalogProvider?.models && typeof catalogProvider.models === 'object'
    ? catalogProvider.models
    : {}
  const models = Object.entries(modelsMap).map(([id, model]) => ({
    id: model?.id ?? id,
    name: model?.name ?? id,
    variants: model?.variants && typeof model.variants === 'object'
      ? Object.keys(model.variants)
      : [],
  }))
  if (models.length === 0) {
    throw new Error(`Antigravity catalog returned zero models: ${JSON.stringify(catalogProvider)}`)
  }
  let chosen = overrideModel
    ? models.find((m) => m.id === overrideModel)
    : models.find((m) => /flash|mini/i.test(m.id) && m.variants.length >= 2)
      ?? models.find((m) => m.variants.length >= 2)
      ?? models[0]
  if (!chosen) {
    throw new Error(`requested model ${overrideModel} not found in Antigravity catalog: ${models.map((m) => m.id).join(', ')}`)
  }
  const firstEffort = overrideEffort ?? chosen.variants[0] ?? null
  const alternateEffort = chosen.variants.find((v) => v !== firstEffort) ?? null
  const alternateModel = models.find((m) => m.id !== chosen.id && m.variants.length > 0)
    ?? models.find((m) => m.id !== chosen.id)
    ?? null
  return { models, chosen, firstEffort, alternateEffort, alternateModel }
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  if (options.help) {
    printHelp()
    return
  }

  const tempRoot = await mkdtemp(path.join(os.tmpdir(), 'chariox-antigravity-drill-'))
  const charioxHome = path.join(tempRoot, 'chariox-home')
  const workspace = options.workspace ?? path.join(tempRoot, 'workspace')
  const worktree = options.worktree ?? workspace
  await mkdir(charioxHome, { recursive: true })
  await mkdir(worktree, { recursive: true })

  const kernelPort = 54500 + Math.floor(Math.random() * 1000)
  const kernelUrl = options.kernel ?? `ws://127.0.0.1:${kernelPort}/kernel`
  let daemon = null
  let client = null
  let sessionId = null
  let sessionEnded = false
  let daemonStdout = ''
  let daemonStderr = ''
  const marker = `CHARIOX_AGY_DRILL_${process.pid}_${Date.now()}`

  try {
    const daemonEnv = {
      ...process.env,
      HOME: process.env.HOME,
      CHARIOX_HOME: charioxHome,
      CHARIOX_KERNEL_PORT: String(kernelPort),
      CHARIOX_MCP_PORT: String(kernelPort + 1000),
      CHARIOX_OPENCODE_PORT: String(kernelPort + 2000),
      CHARIOX_CODEX_PORT: String(kernelPort + 2001),
      CHARIOX_DAEMON_ID: `antigravity-drill-${process.pid}-${Date.now()}`,
      CHARIOX_DAEMON_SOCKET: path.join(tempRoot, 'daemon.sock'),
      CHARIOX_SESSION_HISTORY_DIR: path.join(tempRoot, 'history'),
    }
    if (options.spawnDaemon) {
      const kernelBinary = await resolveKernelBinary()
      daemon = spawn(kernelBinary, [], {
        cwd: workspace,
        env: daemonEnv,
        stdio: ['ignore', 'pipe', 'pipe'],
      })
      daemon.stdout.on('data', (chunk) => { daemonStdout = appendOutput(daemonStdout, chunk) })
      daemon.stderr.on('data', (chunk) => { daemonStderr = appendOutput(daemonStderr, chunk) })
    }

    const clientAuthEnv = options.spawnDaemon ? daemonEnv : process.env
    await waitForKernel(kernelUrl, clientAuthEnv)
    client = new LocalIpcClient(kernelUrl, { localAuthEnvironment: clientAuthEnv })

    // 0. Refresh default Antigravity account profile so machine login is discovered before broad catalog read
    const authRefresh = await client.send(requests.getProviderAuthStatusRequest('antigravity', 'default'))
    log('auth-status-initial', authRefresh)

    // 1. Dynamic Provider Catalog Discovery
    const catalogResponse = unwrap(
      await client.send(requests.getProviderCatalogRequest({ force_refresh: true })),
      'ProviderCatalog',
    )
    const catalog = catalogResponse.catalog ?? {}
    const antigravity = (catalog.all ?? []).find((p) => p.id === 'antigravity')
    if (!antigravity) {
      throw new Error(`antigravity missing from ProviderCatalog.all (ids: ${(catalog.all ?? []).map((p) => p.id).slice(0, 30).join(', ')})`)
    }
    const isConnected = Array.isArray(catalog.connected) && catalog.connected.includes('antigravity')
    if (!isConnected) {
      throw new Error(`antigravity not in ProviderCatalog.connected: ${JSON.stringify(catalog.connected)}`)
    }
    const { models, chosen, firstEffort, alternateEffort, alternateModel } = pickFastModelAndVariants(
      antigravity,
      options.model,
      options.effort,
    )
    log('catalog-verified', {
      connected: isConnected,
      defaultModel: catalog.default?.antigravity ?? null,
      modelCount: models.length,
      models: models.map((m) => ({ id: m.id, name: m.name, variants: m.variants })),
      chosenModel: chosen.id,
      firstEffort,
      alternateEffort,
      alternateModel: alternateModel?.id ?? null,
    })

    // 2. Auth Status & Account Profiles
    const authStatus = unwrap(
      await client.send(requests.getProviderAuthStatusRequest('antigravity', 'default')),
      'ProviderAuthStatus',
    ).status
    if (authStatus.auth_state !== 'authenticated') {
      throw new Error(`expected antigravity auth_state=authenticated, got ${JSON.stringify(authStatus)}`)
    }
    const profiles = unwrap(
      await client.send(requests.listProviderAccountProfilesRequest('antigravity')),
      'ProviderAccountProfilesListed',
    ).profiles
    if (!profiles.some((p) => p.provider === 'antigravity' && p.is_default)) {
      throw new Error(`expected default antigravity account profile, got ${JSON.stringify(profiles)}`)
    }
    log('auth-and-profiles-verified', {
      authState: authStatus.auth_state,
      detectedVersion: authStatus.detected_version,
      profileCount: profiles.length,
    })

    if (options.scenario === 'catalog') {
      log('passed', { scenario: 'catalog' })
      return
    }

    // 3. Create Session + Attach + Launch Antigravity Provider Run
    const session = unwrap(
      await client.send(requests.createSessionRequest(workspace, worktree, undefined, undefined, null, 'off')),
      'SessionCreated',
    ).session
    sessionId = session.id
    const attachment = unwrap(
      await client.send(requests.attachToSessionRequest(session.id, `antigravity-drill-${process.pid}`)),
      'SessionAttached',
    ).attachment

    const launchResponse = await client.send(requests.launchProviderRunRequest(
      session.id,
      'antigravity',
      'default',
      chosen.id,
      firstEffort,
      null,
      null,
    ))
    const launchPayload = launchResponse.ProviderRunLaunched ?? launchResponse.ProviderRunLaunchAccepted
    if (!launchPayload?.provider_run) {
      throw new Error(`unexpected launch response: ${JSON.stringify(launchResponse)}`)
    }
    const launched = await waitForProviderRunReady(client, launchPayload.provider_run.id, options.timeoutMs)
    log('provider-run-launched', {
      providerRunId: launched.id,
      model: launched.model,
      variant: launched.variant,
      endpointMode: launched.endpoint_mode,
    })

    // 4. Echo Turn + Protocol v289 Resume State Verification
    const runEcho = options.scenario === 'all' || options.scenario === 'echo' || options.scenario === 'resume' || options.scenario === 'selection'
    let rememberedMarker = null
    if (runEcho) {
      rememberedMarker = `${marker}_REMEMBERED`
      const prompt = options.scenario === 'all' || options.scenario === 'resume'
        ? [
            `Remember this exact secret token for a later turn: ${rememberedMarker}`,
            `Reply with ONLY this exact marker and nothing else: ${marker}_TURN1`,
          ].join('\n')
        : `Reply with ONLY this exact marker and nothing else: ${marker}_TURN1`
      const turn1 = await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        prompt,
        `${marker}_TURN1`,
        options,
      )
      const afterTurn1 = await getProviderRun(client, launched.id)
      const agySessionId = afterTurn1.resume_state?.antigravity_session_id ?? afterTurn1.provider_session_id
      if (!agySessionId) {
        throw new Error(`expected resume_state.antigravity_session_id after turn 1, got ${JSON.stringify(afterTurn1)}`)
      }
      log('turn1-echo-verified', {
        antigravitySessionId: agySessionId,
        historyEntries: turn1.entries.length,
        tokenUsage: afterTurn1.token_usage ?? null,
      })
    }

    // 5. In-session Model & Thinking Variant Switch (no process restart)
    if (options.scenario === 'all' || options.scenario === 'selection') {
      const targetModel = alternateModel?.id ?? chosen.id
      const targetEffort = alternateModel
        ? (alternateModel.variants?.[0] ?? null)
        : (alternateEffort ?? firstEffort)
      await client.send(requests.updateProviderRunSelectionRequest(session.id, launched.id, {
        model: targetModel,
        variant: targetEffort,
      }))
      const selectionMarker = `${marker}_SELECTION_SWITCHED`
      await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        `Reply with ONLY this exact marker and nothing else: ${selectionMarker}`,
        selectionMarker,
        options,
      )
      const updatedRun = await getProviderRun(client, launched.id)
      if (updatedRun.model !== targetModel) {
        throw new Error(`expected model=${targetModel}, got ${JSON.stringify(updatedRun)}`)
      }
      if (targetEffort && updatedRun.variant !== targetEffort) {
        throw new Error(`expected variant=${targetEffort}, got ${JSON.stringify(updatedRun)}`)
      }
      log('selection-switch-verified', {
        providerRunId: launched.id,
        model: updatedRun.model,
        variant: updatedRun.variant,
      })
    }

    // 6. ACP Session Resume (re-attach to existing antigravity_session_id in a fresh provider run)
    if (options.scenario === 'all' || options.scenario === 'resume') {
      const beforeResume = await getProviderRun(client, launched.id)
      const agySessionId = beforeResume.resume_state?.antigravity_session_id ?? beforeResume.provider_session_id
      if (!agySessionId) {
        throw new Error(`missing antigravity_session_id before resume: ${JSON.stringify(beforeResume)}`)
      }
      const resumeResponse = await client.send(requests.launchProviderRunRequest(
        session.id,
        'antigravity',
        'default',
        chosen.id,
        firstEffort,
        null,
        { providerSessionId: agySessionId },
      ))
      const resumePayload = resumeResponse.ProviderRunLaunched ?? resumeResponse.ProviderRunLaunchAccepted
      if (!resumePayload?.provider_run) {
        throw new Error(`unexpected resume launch response: ${JSON.stringify(resumeResponse)}`)
      }
      await waitForProviderRunReady(client, resumePayload.provider_run.id, options.timeoutMs)
      await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        'What exact secret token were you asked to remember in turn 1? Reply with ONLY that token and nothing else.',
        rememberedMarker,
        options,
      )
      log('resume-verified', {
        resumedFromSessionId: agySessionId,
        resumedProviderRunId: resumePayload.provider_run.id,
        recalledMarker: rememberedMarker,
      })
    }

    // 7. File Attachment Turn
    if (options.scenario === 'all' || options.scenario === 'attachment') {
      const attachmentMarker = `${marker}_ATTACHED`
      const attachmentHistory = await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        'Read the attached text file and reply with ONLY the exact token inside it and nothing else.',
        attachmentMarker,
        options,
        [{
          url: 'artifact://antigravity-provider-drill/token.txt',
          mime: 'text/plain',
          filename: 'antigravity-token.txt',
          contents_base64: Buffer.from(`SECRET_TOKEN=${attachmentMarker}\n`, 'utf8').toString('base64'),
        }],
      )
      log('attachment-verified', {
        attachmentMarker,
        historyEntries: attachmentHistory.entries.length,
      })
    }

    // 8. Tool-Calling Turn (workspace file read)
    if (options.scenario === 'all' || options.scenario === 'tool') {
      const toolSecret = `${marker}_TOOL_FILE_SECRET`
      const fixtureFile = path.join(worktree, 'antigravity-drill-fixture.txt')
      await writeFile(fixtureFile, `DRILL_FILE_TOKEN=${toolSecret}\n`, 'utf8')
      const toolHistory = await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        `Use your file reading tool to read the file \`${fixtureFile}\` in the workspace and reply with ONLY the value after DRILL_FILE_TOKEN= and nothing else.`,
        toolSecret,
        options,
      )
      const toolEntries = toolHistory.entries.filter((entry) => entry?.kind === 'provider_tool')
      log('tool-call-verified', {
        fixtureFile,
        toolSecret,
        toolEntryCount: toolEntries.length,
      })
    }

    // 9. Permission / Approval Interaction Flow (permission_level = required)
    if (options.scenario === 'all' || options.scenario === 'permission') {
      const permSession = unwrap(
        await client.send(requests.createSessionRequest(workspace, worktree, undefined, {
          provider: 'antigravity',
          model: chosen.id,
          effort: firstEffort,
          execution_mode: 'build',
          permission_level: 'required',
        }, null, 'off')),
        'SessionCreated',
      ).session
      const permAttachment = unwrap(
        await client.send(requests.attachToSessionRequest(permSession.id, `antigravity-perm-drill-${process.pid}`)),
        'SessionAttached',
      ).attachment
      const permLaunch = await client.send(requests.launchProviderRunRequest(
        permSession.id,
        'antigravity',
        'default',
        chosen.id,
        firstEffort,
        null,
        null,
      ))
      const permPayload = permLaunch.ProviderRunLaunched ?? permLaunch.ProviderRunLaunchAccepted
      if (!permPayload?.provider_run) {
        throw new Error(`unexpected permission launch response: ${JSON.stringify(permLaunch)}`)
      }
      await waitForProviderRunReady(client, permPayload.provider_run.id, options.timeoutMs)
      const permTarget = path.join(worktree, 'perm-drill-created.txt')
      const permMarker = `${marker}_PERM_OK`
      await client.send(requests.submitPromptRequest(
        permSession.id,
        permAttachment.id,
        null,
        `Run a shell command \`echo ${permMarker} > "${permTarget}"\` and then reply with ONLY ${permMarker}.`,
        [],
      ))
      const approvedInteractionIds = new Set()
      const deadline = Date.now() + options.timeoutMs
      let done = false
      while (Date.now() < deadline && !done) {
        await client.send(requests.pumpTerminalOutputRequest(permSession.id, permAttachment.id)).catch(() => {})
        const stateResp = await client.send(requests.getSessionStateRequest(permSession.id))
        const st = stateResp.SessionState?.session ?? stateResp.SessionStateLoaded?.session ?? null
        const interactions = st?.active_interactions ?? st?.pending_interactions ?? st?.runtime_interactions ?? []
        for (const interaction of interactions) {
          if (
            interaction?.id
            && String(interaction.id).startsWith('antigravity-permission-')
            && !approvedInteractionIds.has(interaction.id)
          ) {
            if (!matchesIntendedPermissionWrite(interaction.message, permMarker, permTarget, worktree)) {
              throw new Error(`unexpected antigravity permission card message did not match intended shell write command (echo ${permMarker} > ${permTarget}): ${JSON.stringify({ title: interaction.title ?? null, message: interaction.message ?? null })}`)
            }
            const choices = interaction.choices ?? []
            const approveOption = choices.find((opt) => opt.id === 'allow_once')
              ?? choices.find((opt) => /allow|approve|once/i.test(String(opt.label ?? opt.id ?? '')))
            if (!approveOption?.id) {
              throw new Error(`permission interaction ${interaction.id} had no approval choice: ${JSON.stringify(interaction)}`)
            }
            const answerResp = await client.send(requests.respondToInteractionRequest(
              permSession.id,
              interaction.id,
              approveOption.id,
              null,
            ))
            const ack = answerResp?.InteractionResponded
            if (!ack || ack.interaction_id !== interaction.id || ack.choice_id !== approveOption.id) {
              throw new Error(`permission interaction ${interaction.id} was not acknowledged with InteractionResponded: ${JSON.stringify(answerResp)}`)
            }
            approvedInteractionIds.add(interaction.id)
          }
        }
        const entries = await readSessionHistoryEntries(client, permSession.id, st)
        if (!st?.active_prompt && providerOutputContainsMarker(entries, permMarker)) {
          done = true
          break
        }
        await sleep(options.pollMs)
      }
      await client.send(requests.endSessionRequest(permSession.id)).catch(() => {})
      if (!done) {
        throw new Error(`permission scenario timed out waiting for ${permMarker}`)
      }
      if (approvedInteractionIds.size === 0) {
        throw new Error('permission scenario completed without observing and approving an antigravity-permission-* interaction')
      }
      const createdText = (await readFile(permTarget, 'utf8')).trim()
      if (!createdText.includes(permMarker)) {
        throw new Error(`permission scenario target file ${permTarget} did not contain ${permMarker}: got ${JSON.stringify(createdText)}`)
      }
      log('permission-verified', {
        permMarker,
        approvedInteractions: approvedInteractionIds.size,
        approvedInteractionIds: [...approvedInteractionIds],
        permTarget,
      })
    }

    // 10. Abort & Recovery
    if (options.scenario === 'abort') {
      await client.send(requests.submitPromptRequest(
        session.id,
        attachment.id,
        null,
        'Write a detailed 15-paragraph essay about distributed consensus algorithms. Keep writing slowly.',
        [],
      ))
      await sleep(2_000)
      await client.send(requests.cancelActivePromptRequest(session.id, attachment.id))
      await waitForNoActivePrompt(client, session.id, attachment.id, options.timeoutMs, options.pollMs)
      const recoveryMarker = `${marker}_ABORT_RECOVERED`
      await submitAndWaitForMarker(
        client,
        session.id,
        attachment.id,
        `Reply with ONLY this exact marker and nothing else: ${recoveryMarker}`,
        recoveryMarker,
        options,
      )
      log('abort-recovery-verified', { recoveryMarker })
    }

    await client.send(requests.endSessionRequest(session.id)).catch(() => {})
    sessionEnded = true
    log('passed', { scenario: options.scenario })
  } catch (error) {
    if (daemonStderr || daemonStdout) {
      await writeFile(path.join(tempRoot, 'daemon.stdout.log'), daemonStdout, 'utf8').catch(() => {})
      await writeFile(path.join(tempRoot, 'daemon.stderr.log'), daemonStderr, 'utf8').catch(() => {})
      console.error('[antigravity-provider-drill] daemon stderr tail:\n' + daemonStderr.slice(-3000))
    }
    throw error
  } finally {
    if (client && sessionId && !sessionEnded) {
      await client.send(requests.endSessionRequest(sessionId)).catch(() => {})
    }
    await client?.close?.().catch(() => {})
    await terminateChild(daemon)
    if (!options.keepTemp) {
      await rm(tempRoot, { recursive: true, force: true }).catch(() => {})
    } else {
      log('kept-temp-dir', { tempRoot })
    }
  }
}

function extractDecodedPermissionCommands(message) {
  const text = String(message ?? '')
  const newlineIdx = text.indexOf('\n')
  const body = newlineIdx >= 0 ? text.slice(newlineIdx + 1).trim() : text.trim()
  if (!body) return { commands: [], cwd: null }
  try {
    const parsed = JSON.parse(body)
    if (typeof parsed === 'string') return { commands: [parsed], cwd: null }
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      const rawCwd = parsed.Cwd ?? parsed.cwd
      const cwd = typeof rawCwd === 'string' && rawCwd.trim() ? rawCwd.trim() : null
      const commands = []
      for (const key of ['CommandLine', 'commandLine', 'command', 'cmd', 'script']) {
        const value = parsed[key]
        if (typeof value === 'string') {
          commands.push(value)
        } else if (Array.isArray(value)) {
          for (const item of value) {
            if (typeof item === 'string') commands.push(item)
          }
        }
      }
      return { commands, cwd }
    }
  } catch {
    return { commands: [], cwd: null }
  }
  return { commands: [], cwd: null }
}

function unquoteShellToken(token) {
  const trimmed = String(token ?? '').trim()
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2)
    || (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2)
  ) {
    return trimmed.slice(1, -1)
  }
  return trimmed
}

export function matchesIntendedPermissionWrite(message, permMarker, permTarget, worktree) {
  const { commands, cwd } = extractDecodedPermissionCommands(message)
  const expectedTarget = path.resolve(permTarget)
  const baseDir = path.resolve(cwd || worktree || path.dirname(expectedTarget))
  const escapedMarker = String(permMarker).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const writeCommandRe = new RegExp(
    `^\\s*echo\\s+(?:"${escapedMarker}"|'${escapedMarker}'|${escapedMarker})\\s*>\\s*("[^"]+"|'[^']+'|\\S+)\\s*$`,
  )
  for (const command of commands) {
    const match = writeCommandRe.exec(command.trim())
    if (!match) continue
    const destination = unquoteShellToken(match[1])
    if (!destination) continue
    const resolved = path.isAbsolute(destination)
      ? path.resolve(destination)
      : path.resolve(baseDir, destination)
    if (resolved === expectedTarget) return true
  }
  return false
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().catch((error) => {
    console.error(error?.stack ?? error)
    process.exit(1)
  })
}
