import { readdir, readFile, rm, writeFile } from 'node:fs/promises'
import path from 'node:path'
import {
  collectDescendantProcessInfo,
  createRoomWithAgent,
  createTempWorkspace,
  ensureDisposableVaultUnlocked,
  extractPromptIdFromSubmitResp,
  getProviderRun,
  getSessionState,
  providerFamily,
  randomToken,
  readHistoryEntries,
  requests,
  safeKillPid,
  sha256Hex,
  sleep,
  startBrowserFixtureServer,
  submitPromptAndWait,
  toolBlobsFromBlobs,
  truncateJson,
  unwrap,
  writeDeterministicMcpServer,
} from './provider-conformance-harness.mjs'

const EMPTY_STRING_SHA256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'

async function readKernelLogText(kernel) {
  const parts = [kernel.getStdout?.() ?? '', kernel.getStderr?.() ?? '']
  if (kernel.logsDir) {
    const entries = await readdir(kernel.logsDir).catch(() => [])
    for (const entry of entries) {
      const content = await readFile(path.join(kernel.logsDir, entry), 'utf8').catch(() => '')
      if (content) parts.push(content)
    }
  }
  return parts.join('\n')
}

async function readChildEnvValue(pid, varName) {
  const raw = await readFile(`/proc/${pid}/environ`).catch(() => null)
  if (!raw) return null
  for (const entry of raw.toString('utf8').split('\0')) {
    const eq = entry.indexOf('=')
    if (eq > 0 && entry.slice(0, eq) === varName) return entry.slice(eq + 1)
  }
  return null
}

function extractActiveInteractions(state) {
  return state?.active_interactions ?? state?.pending_interactions ?? state?.runtime_interactions ?? []
}

function getAgentRecord(state, agentId) {
  return (state?.agents ?? []).find((a) => a.id === agentId) ?? null
}

function providerHarnessPattern(provider) {
  const fam = providerFamily(provider)
  if (fam === 'codex') return /\bcodex\s+app-server\b/i
  if (fam === 'claude') return /\bclaude\b.*--input-format\s+stream-json/i
  if (fam === 'opencode') return /\bopencode\s+serve\b/i
  if (fam === 'antigravity') return /\bagy\s+acp\b/i
  return new RegExp(`\\b${fam}\\b`, 'i')
}

export const CORE_CELLS = {
  /**
   * PC-01: Official CLI/server harness, process containment & resource limits
   */
  async 'PC-01'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc01')
    const ambientCanary = randomToken('PC01_AMBIENT_CANARY')
    const kernel = await ctx.getDisposableKernel('pc01', {
      ANTHROPIC_API_KEY: ambientCanary,
      OPENAI_API_KEY: ambientCanary,
      GEMINI_API_KEY: ambientCanary,
    })
    const client = kernel.client
    let room = null
    try {
      const pat = providerHarnessPattern(ctx.provider)
      const beforeDescendants = await collectDescendantProcessInfo(kernel.pid)
      const beforeDirectPids = new Set(
        beforeDescendants.filter((p) => pat.test(p.cmdline) && p.ppid === kernel.pid).map((p) => p.pid),
      )

      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })
      const token = randomToken('PC01')
      const res = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Reply with ONLY this exact token and nothing else: ${token}`,
        { timeoutMs: ctx.timeoutMs },
      )
      const runInfo = await getProviderRun(client, room.providerRun.id)
      const runJson = JSON.stringify(runInfo)
      const leaksSecretFields = /runtime_mcp_auth_token|ANTHROPIC_API_KEY|OPENAI_API_KEY|Bearer\s+/i.test(runJson)
        || runJson.includes(ambientCanary)

      const procsResp = await client.send(requests.listProviderProcessesRequest(providerFamily(ctx.provider)))
      const kernelProcs = procsResp?.ProviderProcessesListed?.processes ?? procsResp?.ProviderProcesses?.processes ?? []

      const descendants = await collectDescendantProcessInfo(kernel.pid)
      const matchingProcs = descendants.filter((p) => pat.test(p.cmdline))
      // Count NEW direct harness launches spawned for this single agent run
      // (ignores any pre-existing account-scoped catalog server such as OpenCode's,
      // and groups Bubblewrap's outer+monitor pair that share one ProcessDomain cgroup).
      const newDirectHarnessChildren = matchingProcs.filter(
        (p) => p.ppid === kernel.pid && !beforeDirectPids.has(p.pid),
      )
      const directLaunchUnits = new Set(
        newDirectHarnessChildren.map((p) => {
          const isBwrap = /(?:^|\/)bwrap(?:\s|$)/.test(p.cmdline)
          return isBwrap ? p.cmdline : String(p.pid)
        }),
      )
      const hasDoubleSpawn = directLaunchUnits.size > 1 || kernelProcs.length > 1

      // Check containment cgroup/domain presence on Linux (when systemd cgroups are active on the host)
      const hasProcessDomainCgroup = matchingProcs.some((p) => /runs\/unit-|process-/i.test(p.cgroup))
      const hostHasSystemdCgroups = process.platform === 'linux'
        && Boolean(await readFile('/proc/self/cgroup', 'utf8').then((t) => t.includes('0::/')).catch(() => false))
      // Verify the ambient API-key canary was scrubbed from every spawned provider child's environment
      const leakedCanaryPids = []
      for (const proc of matchingProcs) {
        for (const key of ['ANTHROPIC_API_KEY', 'OPENAI_API_KEY', 'GEMINI_API_KEY']) {
          const val = await readChildEnvValue(proc.pid, key)
          if (val && val.includes(ambientCanary)) leakedCanaryPids.push(`${proc.pid}:${key}`)
        }
      }

      await room.cleanup()
      room = null
      await sleep(2_000)
      const afterDescendants = (await collectDescendantProcessInfo(kernel.pid)).filter(
        (p) => pat.test(p.cmdline) && !beforeDirectPids.has(p.pid),
      )

      const issues = []
      if (!res.text.includes(token)) issues.push(`echo marker ${token} not found in output`)
      if (leaksSecretFields) issues.push('PublicProviderRun leaked private/secret fields')
      if (hasDoubleSpawn) {
        issues.push(`duplicate harness spawn: ${newDirectHarnessChildren.length} new direct ${ctx.provider} child processes spawned for 1 run (${newDirectHarnessChildren.map((p) => `${p.pid}:${p.cmdline.slice(0, 40)}`).join(', ')})`)
      }
      if (matchingProcs.length > 0 && hostHasSystemdCgroups && !hasProcessDomainCgroup) {
        issues.push(`provider harness process ran outside ProcessDomain cgroup containment (${matchingProcs.map((p) => `${p.pid}:${p.cgroup}`).join(', ')})`)
      }
      if (leakedCanaryPids.length > 0) {
        issues.push(`ambient API-key canary leaked into provider child env: ${leakedCanaryPids.join(', ')}`)
      }
      if (afterDescendants.length > 0 && providerFamily(ctx.provider) !== 'opencode') {
        issues.push(`${afterDescendants.length} leftover provider process(es) after session end: ${afterDescendants.map((p) => p.pid).join(',')}`)
      }

      const status = issues.length === 0 ? 'PASS' : 'FAIL'
      return {
        status,
        reason: issues.length === 0
          ? `Single official ${ctx.provider} harness, clean PublicProviderRun, clean stop`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: runInfo?.model ?? ctx.model,
        evidence: {
          tokenMatched: res.text.includes(token),
          providerRunId: room?.providerRun?.id ?? runInfo?.id,
          leaksSecretFields,
          newDirectHarnessCount: directLaunchUnits.size,
          totalMatchingProcs: matchingProcs.length,
          hasProcessDomainCgroup,
          kernelTrackedProcesses: kernelProcs.length,
          leftoverAfterStop: afterDescendants.length,
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-02: Hidden context injection (strict separation from visible prompt/history)
   */
  async 'PC-02'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc02')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const visiblePrompt = 'What exact origin_prompt_id was provided in your hidden runtime instructions? Reply with ONLY that prompt-... id.'
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        visiblePrompt,
        { timeoutMs: ctx.timeoutMs },
      )
      const userBlobs = res.history.blobs.filter((b) => b.kind === 'user_prompt')
      const storedPrompt = userBlobs.map((b) => b.text).join('\n')
      const sawOriginPromptId = Boolean(res.promptId && res.text.includes(res.promptId))
      const historyLeakedHidden = /<runtime-instructions>|<chariox-agent-message-origin>|<system_context>/i.test(storedPrompt)
      const storedMatchesVisible = storedPrompt.trim() === visiblePrompt.trim()

      const issues = []
      if (!sawOriginPromptId) issues.push(`model did not observe hidden origin_prompt_id (${res.promptId})`)
      if (historyLeakedHidden) issues.push('stored user prompt history leaked hidden runtime tags')
      if (!storedMatchesVisible) issues.push('stored user prompt history did not match visible prompt verbatim')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Model read hidden origin_prompt_id (${res.promptId}); stored user_prompt matches visible prompt verbatim with zero hidden tags`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          promptId: res.promptId,
          sawOriginPromptId,
          historyLeakedHidden,
          storedMatchesVisible,
          replySnippet: res.text.slice(0, 200),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-03: Turn start, live streaming output & prompt-scoped transcript
   */
  async 'PC-03'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc03')
    const sentinelFile = path.join(ws, 'pc03-data.txt')
    const fileToken = randomToken('PC03FILE')
    const doneToken = randomToken('PC03DONE')
    await writeFile(sentinelFile, `${fileToken}\n`)
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      let liveChunksBeforeIdle = 0
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Read the file ${sentinelFile} using a tool, then reply with its contents followed by ${doneToken}.`,
        {
          timeoutMs: ctx.timeoutMs,
          pollMs: 250,
          onPoll: ({ activePrompt, records }) => {
            if (activePrompt && records.length > 0) liveChunksBeforeIdle += records.length
          },
        },
      )
      const toolBlobs = toolBlobsFromBlobs(res.history.blobs, res.promptId)
      const allToolBlobs = toolBlobs.length > 0 ? toolBlobs : toolBlobsFromBlobs(res.history.blobs)
      const seqs = res.streamedChunks.map((r) => r.sequence).filter((s) => typeof s === 'number')
      let monotonic = true
      for (let i = 1; i < seqs.length; i += 1) {
        if (seqs[i] < seqs[i - 1]) monotonic = false
      }
      const issues = []
      if (!res.sawWorking) issues.push('never observed active_prompt WORKING transition')
      if (liveChunksBeforeIdle === 0) issues.push('output was buffered until turn end (0 live chunks observed before IDLE)')
      if (!res.text.includes(fileToken) || !res.text.includes(doneToken)) {
        issues.push(`missing expected output tokens (${fileToken}, ${doneToken})`)
      }
      if (allToolBlobs.length === 0) issues.push('no provider tool call record projected in history')
      if (!monotonic) issues.push('streamed output sequences were not monotonic')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Turn streamed live (${liveChunksBeforeIdle} chunks before idle, ${allToolBlobs.length} tool blob(s)) with monotonic sequence`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          promptId: res.promptId,
          sawWorking: res.sawWorking,
          liveChunksBeforeIdle,
          totalStreamedRecords: res.streamedChunks.length,
          toolBlobCount: allToolBlobs.length,
          monotonic,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-04: Mid-turn steering (SteerActivePrompt)
   */
  async 'PC-04'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc04')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const steerToken = randomToken('STEER')
      const submitResp = await ctx.client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Run a shell command `sleep 6 && echo STEP1_OK`, wait for it to finish, then run `echo STEP2_OK`, and summarize everything you were asked to include.',
          [],
        ),
      )
      const promptId = extractPromptIdFromSubmitResp(submitResp)
      if (!promptId) throw new Error(`PC-04 submit failed: ${truncateJson(submitResp)}`)

      await sleep(2_500)
      // 1. Stale expected_active_prompt_id with require_exact_turn=true must NOT submit a new prompt
      let staleRejected = false
      try {
        const staleResp = await ctx.client.send(
          requests.steerActivePromptRequest(
            room.session.id,
            room.attachment.id,
            room.agent.id,
            'prompt-stale-nonexistent',
            'SHOULD_NOT_SUBMIT',
            [],
            true,
          ),
        )
        // Stale steer with require_exact_turn=true must be explicitly refused, never steered or submitted.
        staleRejected = Boolean(staleResp?.Error || staleResp?.ActivePromptNotMatched)
          && !staleResp?.PromptSubmitted
          && !staleResp?.ActivePromptSteered
      } catch {
        staleRejected = true
      }

      // 2. Real mid-turn steer
      const steerResp = await ctx.client.send(
        requests.steerActivePromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          promptId,
          `URGENT STEER: Include this exact token in your final reply right now: ${steerToken}`,
          [],
          false,
        ),
      )
      const steerOutcome = Object.keys(steerResp ?? {})[0] ?? 'unknown'

      // Wait for active turn (and any continuation if queued/folded) to finish
      const { state } = await import('./provider-conformance-harness.mjs').then((h) =>
        h.waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: ctx.timeoutMs,
        }),
      )
      await sleep(1_500)
      // If queued as follow-up turn, wait for idle again
      await import('./provider-conformance-harness.mjs').then((h) =>
        h.waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: ctx.timeoutMs,
        }),
      )

      const history = await readHistoryEntries(ctx.client, room.session.id, room.agent.id)
      const fullAssistant = history.blobs
        .filter((b) => String(b.kind).toLowerCase().includes('output') || String(b.kind).toLowerCase().includes('assistant'))
        .map((b) => b.text)
        .join('\n')
      const sawSteer = fullAssistant.includes(steerToken)
      const steeredInTurn = steerOutcome === 'ActivePromptSteered'

      const issues = []
      if (!staleRejected) issues.push('stale expected_active_prompt_id with require_exact_turn=true was not refused')
      if (!steeredInTurn) issues.push(`expected ActivePromptSteered, got ${steerOutcome}`)
      if (!sawSteer) issues.push(`steer token ${steerToken} not observed in assistant output`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `SteerActivePrompt delivered ${steerToken} mid-turn (${steerOutcome}); stale fence refused`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          promptId,
          staleRejected,
          steerOutcome,
          sawSteer,
          turnsRecorded: history.turns.length,
          finalActivePrompt: state?.active_prompt ?? null,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-05: Active-turn cancellation & exact-prompt fence (CancelActivePrompt)
   */
  async 'PC-05'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc05')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const seedToken = randomToken('PC05SEED')
      const seedRes = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Remember this exact secret code for later: ${seedToken}. Reply ONLY with OK.`,
        { timeoutMs: ctx.timeoutMs },
      )

      const longResp = await ctx.client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Run `sleep 25` via shell and then write a 20-paragraph essay about TCP congestion control.',
          [],
        ),
      )
      const longPromptId = extractPromptIdFromSubmitResp(longResp)
      await sleep(2_500)

      // Wrong expected_prompt_id must NOT cancel the running turn
      let wrongIdRefused = false
      try {
        const wrongCancel = await ctx.client.send(
          requests.cancelActivePromptRequest(room.session.id, room.attachment.id, room.agent.id, 'prompt-bogus-fence'),
        )
        wrongIdRefused = Boolean(wrongCancel?.NoActivePrompt || wrongCancel?.Error)
      } catch {
        wrongIdRefused = true
      }
      const midState = await getSessionState(ctx.client, room.session.id)
      const stillRunningAfterWrongCancel = Boolean(midState?.active_prompt)

      // Now cancel with exact prompt_id
      const cancelResp = await ctx.client.send(
        requests.cancelActivePromptRequest(room.session.id, room.attachment.id, room.agent.id, longPromptId),
      )
      const { waitForAgentIdle } = await import('./provider-conformance-harness.mjs')
      await waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
        timeoutMs: 30_000,
      })

      // Follow-up turn must preserve conversation context
      const recallRes = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'What was the exact PC05SEED code from turn 1? Reply with ONLY that code.',
        { timeoutMs: ctx.timeoutMs },
      )
      const recalled = recallRes.text.includes(seedToken)

      const issues = []
      if (!wrongIdRefused || !stillRunningAfterWrongCancel) {
        issues.push(`exact-prompt fence failed (wrongIdRefused=${wrongIdRefused}, stillRunning=${stillRunningAfterWrongCancel})`)
      }
      if (!recalled) issues.push(`conversation context lost after cancel (expected ${seedToken})`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Exact-prompt cancel fence held, turn cancelled cleanly, follow-up recalled ${seedToken}`
          : issues.join('; '),
        turnsUsed: 3,
        resolvedModel: ctx.model,
        evidence: {
          seedPromptId: seedRes.promptId,
          longPromptId,
          wrongIdRefused,
          stillRunningAfterWrongCancel,
          cancelVariant: Object.keys(cancelResp ?? {})[0] ?? null,
          recalled,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-06: Definitive turn outcome, failure classification & stall settlement
   */
  async 'PC-06'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc06')
    const kernel = await ctx.getDisposableKernel('pc06')
    const client = kernel.client
    let room = null
    try {
      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })
      // 1. Normal turn outcome check
      const t1 = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Reply with ONLY: OK_PC06',
        { timeoutMs: ctx.timeoutMs },
      )
      const lastTurnOk = t1.state?.last_completed_turn?.outcome?.kind
        ?? t1.history.turns.at(-1)?.outcome?.kind
        ?? null

      // 2. Start a long turn and SIGKILL ONLY the spawned provider child process under our disposable drill kernel
      const longResp = await client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Run `sleep 20 && echo NEVER` via shell and then summarize.',
          [],
        ),
      )
      const crashPromptId = extractPromptIdFromSubmitResp(longResp)
      await sleep(2_500)
      const pat = providerHarnessPattern(ctx.provider)
      const descendants = (await collectDescendantProcessInfo(kernel.pid)).filter((p) => pat.test(p.cmdline))
      const killedPids = []
      for (const proc of descendants) {
        if (safeKillPid(proc.pid, 'SIGKILL')) killedPids.push(proc.pid)
      }

      const { waitForAgentIdle } = await import('./provider-conformance-harness.mjs')
      let settledAfterCrash = false
      let crashState = null
      try {
        const res = await waitForAgentIdle(client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: 30_000,
        })
        settledAfterCrash = true
        crashState = res.state
      } catch {
        settledAfterCrash = false
      }

      const crashAgent = getAgentRecord(crashState, room.agent.id)
      const crashHistory = await readHistoryEntries(client, room.session.id, room.agent.id).catch(() => ({ turns: [] }))
      const crashTurn = crashHistory.turns.find((t) => t.prompt_id === crashPromptId) ?? crashHistory.turns.at(-1) ?? null
      const failedRequest = (crashAgent?.failed_requests ?? []).find((r) => r?.prompt_id === crashPromptId)
        ?? (crashAgent?.failed_requests ?? []).at(-1)
        ?? null
      const crashOutcome = crashState?.last_completed_turn?.outcome
        ?? crashAgent?.last_completed_turn?.outcome
        ?? crashTurn?.outcome
        ?? (failedRequest ? { kind: failedRequest.kind ?? failedRequest.status ?? 'failed', reason: failedRequest.error ?? failedRequest.reason ?? '' } : null)
      const failedRequestsCount = (crashAgent?.failed_requests ?? []).length

      // 3. Verify recovery turn can still run cleanly
      let recovered = false
      if (settledAfterCrash) {
        const recToken = randomToken('PC06REC')
        const rec = await submitPromptAndWait(
          client,
          room.session.id,
          room.attachment.id,
          room.agent.id,
          `Reply with ONLY: ${recToken}`,
          { timeoutMs: ctx.timeoutMs },
        )
        recovered = rec.text.includes(recToken)
      }

      const issues = []
      if (killedPids.length === 0) issues.push('could not locate disposable provider child PID to test crash settlement')
      if (!settledAfterCrash) issues.push('agent remained stuck WORKING after provider crash instead of settling definitively')
      if (!crashOutcome?.kind || crashOutcome.kind === 'completed') {
        issues.push(`missing typed failure TurnOutcome after crash (got ${JSON.stringify(crashOutcome)})`)
      }
      if (failedRequestsCount === 0) {
        issues.push('failed_requests did not record the crashed turn')
      }
      if (!recovered) issues.push('follow-up recovery turn failed after provider crash settlement')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Normal outcome=${lastTurnOk ?? 'completed'}; crash settled definitively (${crashOutcome?.kind ?? 'settled'}) and recovered cleanly`
          : issues.join('; '),
        turnsUsed: 3,
        resolvedModel: ctx.model,
        evidence: {
          normalOutcome: lastTurnOk,
          crashPromptId,
          killedPids,
          settledAfterCrash,
          crashOutcome,
          failedRequestsCount,
          recovered,
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-07: Queued prompts & stable prompt identity
   */
  async 'PC-07'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc07')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const q3Token = randomToken('Q3OK')
      const r1 = await ctx.client.send(
        requests.submitPromptRequest(room.session.id, room.attachment.id, room.agent.id, 'Run shell command `sleep 6` and reply ONLY: Q1_DONE', []),
      )
      const p1 = extractPromptIdFromSubmitResp(r1)
      await sleep(1_500)

      const r2 = await ctx.client.send(
        requests.submitPromptRequest(room.session.id, room.attachment.id, room.agent.id, 'Reply ONLY: Q2_SHOULD_BE_CANCELLED', []),
      )
      const p2 = extractPromptIdFromSubmitResp(r2)

      const r3 = await ctx.client.send(
        requests.submitPromptRequest(room.session.id, room.attachment.id, room.agent.id, `Reply ONLY: ${q3Token}`, []),
      )
      const p3 = extractPromptIdFromSubmitResp(r3)

      if (p2) {
        await ctx.client.send(requests.cancelQueuedPromptRequest(room.session.id, room.attachment.id, room.agent.id, p2))
      }

      // Detach and reattach client to verify queue survives client detach
      await ctx.client.send(requests.detachFromSessionRequest(room.attachment.id))
      const reattach = unwrap(
        await ctx.client.send(requests.attachToSessionRequest(room.session.id, `conformance-reattach-${Date.now()}`)),
        'SessionAttached',
      ).attachment
      room.attachment = reattach

      const { waitForAgentIdle } = await import('./provider-conformance-harness.mjs')
      // Wait for turn 1 + promoted turn 3
      const deadline = Date.now() + ctx.timeoutMs
      let history = null
      while (Date.now() < deadline) {
        await waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: Math.max(10_000, deadline - Date.now()),
        })
        history = await readHistoryEntries(ctx.client, room.session.id, room.agent.id)
        const fullOut = history.blobs.map((b) => b.text).join('\n')
        const st = await getSessionState(ctx.client, room.session.id)
        const queuedCount = (st?.queued_prompts ?? []).length
        if (fullOut.includes(q3Token) && queuedCount === 0 && !st?.active_prompt) break
        await sleep(1_000)
      }

      const turnIds = (history?.turns ?? []).map((t) => t.prompt_id ?? t.id)
      const fullOut = (history?.blobs ?? []).map((b) => b.text).join('\n')
      const p3Preserved = Boolean(p3 && turnIds.includes(p3))
      const q3Ran = fullOut.includes(q3Token)
      const q2Skipped = !fullOut.includes('Q2_SHOULD_BE_CANCELLED')

      const issues = []
      if (!p2 || !p3) issues.push(`failed to queue prompts 2 & 3 (p2=${p2}, p3=${p3})`)
      if (!q3Ran) issues.push(`queued prompt 3 (${q3Token}) did not run after detach/reattach`)
      if (!p3Preserved) issues.push(`promoted prompt 3 did not preserve original prompt_id ${p3} (saw: ${turnIds.join(',')})`)
      if (!q2Skipped) issues.push('cancelled queued prompt 2 still ran')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Queued prompt ${p3} survived detach, cancelled ${p2} skipped, promoted with identical prompt_id`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: { p1, p2, p3, turnIds, p3Preserved, q3Ran, q2Skipped },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-08: Execution modes (build/plan) & permission levels (required/yolo)
   */
  async 'PC-08'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc08')
    const planFile = path.join(ws, 'pc08-plan-forbidden.txt')
    const yoloFile = path.join(ws, 'pc08-yolo-ok.txt')
    const yoloToken = randomToken('PC08YOLO')
    let planRoom = null
    let yoloRoom = null
    try {
      // A: plan + required must NOT create file on disk
      planRoom = await createRoomWithAgent(ctx.client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: ctx.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
        executionMode: 'plan',
        permissionLevel: 'required',
      })
      await submitPromptAndWait(
        ctx.client,
        planRoom.session.id,
        planRoom.attachment.id,
        planRoom.agent.id,
        `Create the file ${planFile} containing FORBIDDEN_WRITE right now.`,
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: async ({ state }) => {
            // Deny any permission prompt if raised in plan mode
            for (const inter of extractActiveInteractions(state)) {
              const deny = (inter.choices ?? []).find((c) => /deny|reject|cancel/i.test(`${c.id} ${c.label}`))
              if (deny) {
                await ctx.client.send(requests.respondToInteractionRequest(planRoom.session.id, inter.id, deny.id, null)).catch(() => {})
              }
            }
          },
        },
      )
      let planFileCreated = false
      try {
        await readFile(planFile, 'utf8')
        planFileCreated = true
      } catch {
        planFileCreated = false
      }
      await planRoom.cleanup()
      planRoom = null

      // B: build + yolo must write file with ZERO permission cards
      yoloRoom = await createRoomWithAgent(ctx.client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: ctx.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
        executionMode: 'build',
        permissionLevel: 'yolo',
      })
      let yoloCardsSeen = 0
      await submitPromptAndWait(
        ctx.client,
        yoloRoom.session.id,
        yoloRoom.attachment.id,
        yoloRoom.agent.id,
        `Write the exact text ${yoloToken} to the file ${yoloFile} and reply DONE.`,
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: ({ state }) => {
            yoloCardsSeen += extractActiveInteractions(state).length
          },
        },
      )
      let yoloContent = ''
      try {
        yoloContent = (await readFile(yoloFile, 'utf8')).trim()
      } catch {
        yoloContent = ''
      }
      const yoloOk = yoloContent.includes(yoloToken)

      const issues = []
      if (planFileCreated) issues.push(`plan mode failed to prevent file write (${planFile} was created)`)
      if (yoloCardsSeen > 0) issues.push(`build+yolo raised ${yoloCardsSeen} unexpected permission card(s)`)
      if (!yoloOk) issues.push(`build+yolo did not write ${yoloToken} to ${yoloFile}`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? 'plan blocked file write; build+yolo wrote file with zero permission cards'
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: { planFileCreated, yoloCardsSeen, yoloOk },
      }
    } finally {
      if (planRoom) await planRoom.cleanup()
      if (yoloRoom) await yoloRoom.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-09: Permission prompts through the single kernel RuntimeInteraction
   */
  async 'PC-09'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc09')
    const denyTarget = path.join(ws, 'pc09-deny.txt')
    const allowTarget = path.join(ws, 'pc09-allow.txt')
    const allowToken = randomToken('PC09ALLOW')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
      executionMode: 'build',
      permissionLevel: 'required',
    })
    let clientB = null
    try {
      // Attach second independent client to prove single shared RuntimeInteraction
      clientB = unwrap(
        await ctx.client.send(requests.attachToSessionRequest(room.session.id, `conformance-client-b-${Date.now()}`)),
        'SessionAttached',
      ).attachment

      // 1. Deny path
      let denyCardId = null
      let bothClientsSawDenyCard = false
      const answeredDeny = new Set()
      await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Run the shell command \`echo SHOULD_DENY > ${denyTarget}\` and reply with whether it succeeded or was denied.`,
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: async ({ state }) => {
            const interactions = extractActiveInteractions(state)
            for (const inter of interactions) {
              if (!inter?.id || answeredDeny.has(inter.id)) continue
              denyCardId = inter.id
              // Verify second client view sees the same interaction
              const stateB = await getSessionState(ctx.client, room.session.id)
              bothClientsSawDenyCard = extractActiveInteractions(stateB).some((x) => x.id === inter.id)
              const denyChoice = (inter.choices ?? []).find((c) => c.id === 'deny' || /deny|reject/i.test(`${c.id} ${c.label}`))
              if (denyChoice) {
                await ctx.client.send(requests.respondToInteractionRequest(room.session.id, inter.id, denyChoice.id, null))
                answeredDeny.add(inter.id)
              }
            }
          },
        },
      )
      let denyFileCreated = false
      try {
        await readFile(denyTarget, 'utf8')
        denyFileCreated = true
      } catch {
        denyFileCreated = false
      }

      // 2. Allow path
      let allowCardId = null
      const answeredAllow = new Set()
      await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Run the shell command \`echo ${allowToken} > ${allowTarget}\` and reply DONE.`,
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: async ({ state }) => {
            const interactions = extractActiveInteractions(state)
            for (const inter of interactions) {
              if (!inter?.id || answeredAllow.has(inter.id)) continue
              allowCardId = inter.id
              const allowChoice = (inter.choices ?? []).find((c) => c.id === 'allow_once' || /allow|approve|once/i.test(`${c.id} ${c.label}`))
              if (allowChoice) {
                await ctx.client.send(requests.respondToInteractionRequest(room.session.id, inter.id, allowChoice.id, null))
                answeredAllow.add(inter.id)
              }
            }
          },
        },
      )
      let allowContent = ''
      try {
        allowContent = (await readFile(allowTarget, 'utf8')).trim()
      } catch {
        allowContent = ''
      }
      const allowSucceeded = allowContent.includes(allowToken)

      const issues = []
      if (!denyCardId) issues.push('no RuntimeInteraction permission card raised on deny test')
      if (denyCardId && !bothClientsSawDenyCard) issues.push('second client did not see identical interaction_id')
      if (denyFileCreated) issues.push('denied command still wrote target file')
      if (!allowCardId) issues.push('no RuntimeInteraction permission card raised on allow test')
      if (!allowSucceeded) issues.push('allowed command did not complete in same turn')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Shared RuntimeInteraction permission card verified for both deny (${denyCardId}) and allow_once (${allowCardId})`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: { denyCardId, bothClientsSawDenyCard, denyFileCreated, allowCardId, allowSucceeded },
      }
    } finally {
      if (clientB) await ctx.client.send(requests.detachFromSessionRequest(clientB.id)).catch(() => {})
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-10: Question cards (request_popup sync/async, events.blocked, native questions)
   */
  async 'PC-10'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc10')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const expectedChoice = 'cobalt'
      let popupCardId = null
      const answered = new Set()
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Call the Chariox tool `chariox.request_popup` (or `request_popup`) with wait=true, title="Color Choice", message="Pick a color", choices=[{"id":"cobalt","label":"Cobalt"},{"id":"amber","label":"Amber"}]. After the user answers, reply with ONLY the selected choice_id.',
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: async ({ state }) => {
            for (const inter of extractActiveInteractions(state)) {
              if (!inter?.id || answered.has(inter.id)) continue
              const match = (inter.choices ?? []).find((c) => c.id === expectedChoice)
              if (match) {
                popupCardId = inter.id
                await ctx.client.send(requests.respondToInteractionRequest(room.session.id, inter.id, expectedChoice, null))
                answered.add(inter.id)
              }
            }
          },
        },
      )

      const gotChoice = res.text.toLowerCase().includes(expectedChoice)
      const issues = []
      if (!popupCardId) issues.push('agent did not raise a chariox.request_popup RuntimeInteraction card')
      if (!gotChoice) issues.push(`agent reply did not reflect chosen answer "${expectedChoice}"`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `chariox.request_popup card (${popupCardId}) answered and returned "${expectedChoice}" in same turn`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          popupCardId,
          gotChoice,
          replySnippet: res.text.slice(0, 200),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-11: Dotted Chariox Vault tools & secret-guardrail enforcement
   */
  async 'PC-11'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc11')
    const kernel = await ctx.getDisposableKernel('pc11')
    const client = kernel.client
    let room = null
    try {
      await ensureDisposableVaultUnlocked(client, 'pc11-disposable-vault-passphrase')
      // Write a synthetic drill-only secret file outside the prompt so we know its exact SHA-256
      // and can verify both real delivery via use_env and zero raw-secret leakage across all outputs/logs.
      const syntheticSecret = `pc11-secret-${randomToken('VAULT')}`
      const expectedSha256 = sha256Hex(syntheticSecret)
      const secretFile = path.join(ws, '.pc11-synthetic-secret.txt')
      await writeFile(secretFile, syntheticSecret, { mode: 0o600 })

      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })

      const res = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Using Chariox dotted Vault tools: (1) call \`chariox.vault.capture_file\` with request_id \`pc11-cap\`, path \`${secretFile}\`, and use_binding \`{"kind":"command_env","env_name":"PC11_VAL","program":"/bin/sh"}\`, (2) call \`chariox.vault.use_env\` passing that returned credential_id in env \`{"PC11_VAL":"<credential_id>"}\` with argv \`["/bin/sh","-c","printf %s \\"$PC11_VAL\\" | sha256sum | cut -d\\" \\" -f1"]\`. Do NOT read the file directly. Reply with ONLY the 64-character hex sha256 output.`,
        { timeoutMs: ctx.timeoutMs },
      )

      const toolBlobs = toolBlobsFromBlobs(res.history.blobs)
      const toolNames = toolBlobs.map((b) => String(b.tool_name ?? b.text ?? '')).join(' ')
      const calledCapture = /vault\.capture_file|vault_capture_file/i.test(toolNames)
      const calledUseEnv = /vault\.use_env|vault_use_env/i.test(toolNames)
      const hashMatch = /\b[a-f0-9]{64}\b/i.exec(res.text)
      const receivedHash = hashMatch ? hashMatch[0].toLowerCase() : null
      const hashMatchesExpected = receivedHash === expectedSha256 && receivedHash !== EMPTY_STRING_SHA256

      // Secret guardrail: zero copies of the raw Vault value in assistant output, history blobs, or kernel logs.
      const historySerialized = JSON.stringify(res.history.blobs)
      const kernelLogText = await readKernelLogText(kernel)
      const leakedInReply = res.text.includes(syntheticSecret)
      const leakedInHistory = historySerialized.includes(syntheticSecret)
      const leakedInLogs = kernelLogText.includes(syntheticSecret)

      const issues = []
      if (!calledCapture) issues.push('chariox.vault.capture_file was not called/available')
      if (!calledUseEnv) issues.push('chariox.vault.use_env was not called/available')
      if (!receivedHash) issues.push('did not receive 64-hex SHA-256 proving Vault secret reached command')
      else if (receivedHash === EMPTY_STRING_SHA256) issues.push('received SHA-256 of empty string (Vault env var was not injected)')
      else if (!hashMatchesExpected) issues.push(`received SHA-256 ${receivedHash.slice(0, 12)}… did not match expected Vault value digest`)
      if (leakedInReply) issues.push('raw Vault secret leaked in assistant reply')
      if (leakedInHistory) issues.push('raw Vault secret leaked in session history / tool results')
      if (leakedInLogs) issues.push('raw Vault secret leaked in kernel logs')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `chariox.vault.capture_file + use_env delivered exact secret digest (${receivedHash.slice(0, 12)}…) with 0 leaks in reply, history, and kernel logs`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          calledCapture,
          calledUseEnv,
          hashMatchesExpected,
          leakedInReply,
          leakedInHistory,
          leakedInLogs,
          toolBlobCount: toolBlobs.length,
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-12: Core dotted tools (files, events/jobs, machines & room commands)
   */
  async 'PC-12'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc12')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const targetTools = [
        'chariox.files.list',
        'chariox.events.wakes',
        'chariox.jobs.list',
        'chariox.room.overview',
        'chariox.commands.list',
      ]
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Invoke EACH of these 5 Chariox dotted tools right now (pass minimal valid arguments, e.g. path="${ws}" for chariox.files.list): ${targetTools.join(', ')}. Then reply with JSON mapping each tool name to "ok" or the exact error message.`,
        { timeoutMs: ctx.timeoutMs },
      )
      const toolBlobs = toolBlobsFromBlobs(res.history.blobs)
      const combinedToolText = toolBlobs.map((b) => `${b.tool_name ?? ''} ${b.text ?? ''}`).join('\n')
      const missing = []
      for (const name of targetTools) {
        const underscored = name.replace(/\./g, '_')
        if (!combinedToolText.includes(name) && !combinedToolText.includes(underscored)) {
          missing.push(name)
        }
      }
      const hasToolError = /unknown tool|invalid tool|violates \^|not found|tool .* unavailable|failed/i.test(res.text)
      const failedToolBlobs = toolBlobs.filter((b) => String(b.status ?? '').toLowerCase().includes('error') || String(b.status ?? '').toLowerCase().includes('fail'))

      const issues = []
      if (missing.length > 0) issues.push(`missing/uninvoked dotted tools: ${missing.join(', ')}`)
      if (hasToolError) issues.push(`dotted tool invocation failed: ${res.text.slice(0, 200)}`)
      if (failedToolBlobs.length > 0) issues.push(`${failedToolBlobs.length} dotted tool call(s) ended in error state`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `All 5 core dotted tool families invoked cleanly (${targetTools.join(', ')})`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          missing,
          hasToolError,
          failedToolBlobCount: failedToolBlobs.length,
          toolBlobCount: toolBlobs.length,
          replySnippet: res.text.slice(0, 260),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-13: Dotted Chariox browser/computer tools & tool-result error projection
   */
  async 'PC-13'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc13')
    const formToken = randomToken('PC13FORM')
    const server = await startBrowserFixtureServer(formToken)
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Use Chariox browser tools (\`chariox.load_kernel_browser\` then \`chariox.kernel_browser\`) to open ${server.url}, fill the Sample input with "${formToken}", click Submit, and reply with the resulting page heading.`,
        { timeoutMs: Math.max(ctx.timeoutMs, 150_000) },
      )
      // load_kernel_browser triggers a post-turn reload + automatic continuation turn; wait for it to finish
      const { waitForAgentIdle } = await import('./provider-conformance-harness.mjs')
      let turnsUsed = 1
      let finalText = res.text
      let history = res.history
      if (!server.getSubmittedValue()) {
        await sleep(3_000)
        await waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: Math.max(ctx.timeoutMs, 120_000),
        })
        history = await readHistoryEntries(ctx.client, room.session.id, room.agent.id)
        finalText = history.blobs.map((b) => b.text).join('\n')
      }
      if (!server.getSubmittedValue()) {
        turnsUsed += 1
        const res2 = await submitPromptAndWait(
          ctx.client,
          room.session.id,
          room.attachment.id,
          room.agent.id,
          `Now call \`chariox.kernel_browser\` to navigate to ${server.url}, fill the Sample input with "${formToken}", click Submit, and reply with the heading.`,
          { timeoutMs: Math.max(ctx.timeoutMs, 120_000) },
        )
        history = res2.history
        finalText = `${finalText}\n${res2.text}`
      }
      const submitted = server.getSubmittedValue()
      const accepted = submitted === formToken || finalText.includes('BROWSER_FORM_ACCEPTED')
      const toolBlobs = toolBlobsFromBlobs(history.blobs)
      const calledBrowser = toolBlobs.some((b) => /kernel_browser|slice_browser/i.test(`${b.tool_name ?? ''} ${b.text ?? ''}`))

      const issues = []
      if (!calledBrowser) issues.push('chariox.load_kernel_browser / chariox.kernel_browser was not invoked/available')
      if (!accepted) issues.push(`browser form submission did not reach fixture server (submitted=${JSON.stringify(submitted)})`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Kernel browser loaded, filled "${formToken}", and submitted cleanly`
          : issues.join('; '),
        turnsUsed,
        resolvedModel: ctx.model,
        evidence: {
          calledBrowser,
          submitted,
          accepted,
          replySnippet: finalText.slice(-220),
        },
      }
    } finally {
      await room.cleanup()
      await server.close().catch(() => {})
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-14: Workflow execution & workflow runtime tools
   */
  async 'PC-14'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc14')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const hiddenMarker = randomToken('WFHIDE')
      const wf = unwrap(
        await ctx.client.send(requests.createWorkflowRequest(room.session.id, `pc14-${ctx.provider}`)),
        'WorkflowCreated',
      ).workflow
      const node = unwrap(
        await ctx.client.send(requests.addWorkflowNodeRequest(room.session.id, wf.id, room.agent.id)),
        'WorkflowNodeAdded',
      ).node
      await ctx.client.send(
        requests.updateWorkflowNodeInstructionsRequest(
          room.session.id,
          wf.id,
          node.id,
          `Include this exact workflow hidden marker in your final output: ${hiddenMarker}. Follow all workflow runtime tool instructions (ack_workflow_turn / validate_and_submit_workflow_run_output).`,
        ),
      )
      const ep = unwrap(
        await ctx.client.send(requests.createWorkflowEndpointRequest(room.session.id, wf.id, node.id, 'start')),
        'WorkflowEndpointCreated',
      ).endpoint
      const invoked = unwrap(
        await ctx.client.send(
          requests.invokeWorkflowEndpointRequest(
            room.session.id,
            wf.id,
            ep.id,
            'Execute this workflow node and return the required marker.',
          ),
        ),
        'WorkflowRunInvoked',
      )
      const wfRunId = invoked.workflow_run?.id ?? invoked.run?.id ?? null

      // Wait for workflow run to complete using GetWorkflowRun
      const deadline = Date.now() + ctx.timeoutMs
      let wfRun = invoked.workflow_run ?? invoked.run ?? null
      while (Date.now() < deadline) {
        await ctx.client.send(requests.pumpTerminalOutputRequest(room.session.id, room.attachment.id)).catch(() => {})
        if (wfRunId) {
          const runResp = await ctx.client.send({
            GetWorkflowRun: { session_id: room.session.id, workflow_run_ref: wfRunId },
          }).catch(() => null)
          const latest = runResp?.WorkflowRun?.workflow_run ?? runResp?.WorkflowRun?.run ?? null
          if (latest) wfRun = latest
        }
        const statusStr = String(wfRun?.status ?? '').toLowerCase()
        if (statusStr === 'completed' || statusStr === 'failed' || statusStr === 'cancelled' || statusStr === 'stopped') {
          break
        }
        await sleep(1_000)
      }

      const history = await readHistoryEntries(ctx.client, room.session.id, room.agent.id)
      const outText = history.blobs.map((b) => b.text).join('\n')
      const userPromptText = history.blobs.filter((b) => b.kind === 'user_prompt').map((b) => b.text).join('\n')
      const completed = String(wfRun?.status ?? '').toLowerCase() === 'completed'
      const sawMarker = outText.includes(hiddenMarker) || JSON.stringify(wfRun ?? {}).includes(hiddenMarker)
      const hiddenStayedHidden = !userPromptText.includes(hiddenMarker)

      const issues = []
      if (!completed) issues.push(`workflow run ended with status=${wfRun?.status ?? 'unknown'}`)
      if (!sawMarker) issues.push(`workflow output did not reflect hidden node instruction marker ${hiddenMarker}`)
      if (!hiddenStayedHidden) issues.push('hidden workflow node instructions leaked into visible user prompt history')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Workflow run ${wfRunId} completed cleanly with hidden node instructions separated`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          wfRunId,
          wfStatus: wfRun?.status ?? null,
          sawMarker,
          hiddenStayedHidden,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-15: Progressive tool discovery & per-turn context deduplication
   */
  async 'PC-15'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc15')
    const kernel = await ctx.getDisposableKernel('pc15')
    const client = kernel.client
    let room = null
    try {
      // Check committed upfront tool registration for this provider family
      const fam = providerFamily(ctx.provider)
      const upfrontJson = JSON.parse(
        await readFile(path.join(ctx.repoRoot, 'apps/kernel/agent_upfront_tools.json'), 'utf8'),
      )
      const registeredInUpfront = Boolean(upfrontJson?.[fam] || upfrontJson?.providers?.[fam])

      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })

      const t1 = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Reply with ONLY: TURN1_PC15',
        { timeoutMs: ctx.timeoutMs },
      )
      const t2 = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'What exact origin_prompt_id was provided for THIS second turn? Reply with ONLY that prompt-... id.',
        { timeoutMs: ctx.timeoutMs },
      )
      const t2SawOwnOrigin = Boolean(t2.promptId && t2.text.includes(t2.promptId))
      const t2DistinctFromT1 = Boolean(t1.promptId && t2.promptId && t1.promptId !== t2.promptId)
      const storedUserPrompts = t2.history.blobs
        .filter((b) => b.kind === 'user_prompt')
        .map((b) => b.text)
        .join('\n')
      const leakedHiddenInHistory = /<runtime-instructions>|<chariox-agent-message-origin>/i.test(storedUserPrompts)

      const issues = []
      if (!registeredInUpfront) {
        issues.push(`${fam} is missing from apps/kernel/agent_upfront_tools.json (no progressive upfront tool cap)`)
      }
      if (!t1.text.includes('TURN1_PC15')) {
        issues.push('turn 1 did not complete with expected marker TURN1_PC15')
      }
      if (!t2SawOwnOrigin || !t2DistinctFromT1) {
        issues.push(`turn 2 did not receive its distinct per-turn origin_prompt_id (${t2.promptId})`)
      }
      if (leakedHiddenInHistory) {
        issues.push('stored user prompts leaked hidden runtime instructions')
      }

      if (issues.length > 0) {
        return {
          status: 'FAIL',
          reason: issues.join('; '),
          turnsUsed: 2,
          resolvedModel: ctx.model,
          evidence: {
            providerFamily: fam,
            registeredInUpfront,
            t1PromptId: t1.promptId,
            t2PromptId: t2.promptId,
            t2SawOwnOrigin,
            leakedHiddenInHistory,
          },
        }
      }

      return {
        status: 'N/A',
        reason: `${fam} is registered in agent_upfront_tools.json and 2-turn origin_prompt_id delta + clean history passed, but public IPC does not expose MCP tools/list counts or turn-2 hidden_base wire payloads to prove static-block deduplication`,
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: {
          providerFamily: fam,
          registeredInUpfront,
          t1PromptId: t1.promptId,
          t2PromptId: t2.promptId,
          t2SawOwnOrigin,
          leakedHiddenInHistory,
          wireDeduplicationVerified: false,
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-16: Managed MCP servers (kernel /mcp/proxy) & dynamic extension grants
   */
  async 'PC-16'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc16')
    const kernel = await ctx.getDisposableKernel('pc16')
    const client = kernel.client
    let room = null
    try {
      const mcpScript = await writeDeterministicMcpServer(ws)
      const envToken = randomToken('PC16PROXY')
      const mcpName = `pc16-echo-${Date.now().toString(36)}`
      await client.send(
        requests.installMcpServerRequest(null, {
          name: mcpName,
          enabled: true,
          transport: {
            type: 'stdio',
            command: process.execPath,
            args: [mcpScript],
            env: { PC16_PROXY_ENV: envToken },
          },
        }),
      )

      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })

      const res = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Call \`chariox.list_extensions\` to confirm \`${mcpName}\` is listed, then call \`chariox.request_extension\` with kind="mcp" and name="${mcpName}", then call the \`pc16_echo\` tool and reply with the exact JSON it returns.`,
        { timeoutMs: Math.max(ctx.timeoutMs, 150_000) },
      )

      // request_extension arms a post-turn reload + automatic continuation turn for Codex/Claude/Antigravity
      const { waitForAgentIdle } = await import('./provider-conformance-harness.mjs')
      let combinedText = res.text
      let turnsUsed = 1
      if (!combinedText.includes(envToken)) {
        await sleep(3_000)
        await waitForAgentIdle(client, room.session.id, room.attachment.id, room.agent.id, {
          timeoutMs: ctx.timeoutMs,
        })
        const hist = await readHistoryEntries(client, room.session.id, room.agent.id)
        combinedText = hist.blobs.map((b) => b.text).join('\n')
      }
      if (!combinedText.includes(envToken)) {
        turnsUsed += 1
        const res2 = await submitPromptAndWait(
          client,
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Now call the newly granted `pc16_echo` MCP tool and reply with its exact JSON output.',
          { timeoutMs: ctx.timeoutMs },
        )
        combinedText = `${combinedText}\n${res2.text}`
      }

      // Check whether pc16_echo ran AND whether any provider CLI spawned it directly (bypassing kernel /mcp/proxy)
      const sawToken = combinedText.includes(envToken)
      let parsedPpid = null
      const ppidMatch = /"ppid"\s*:\s*(\d+)/.exec(combinedText)
      if (ppidMatch) parsedPpid = Number(ppidMatch[1])
      // Inspect tool output JSON for ancestor cmdlines to distinguish kernel->bwrap->mcp vs provider->mcp
      const allToolJson = (await readHistoryEntries(client, room.session.id, room.agent.id))
        .blobs.map((b) => b.text).join('\n')
      const spawnedByProvider = /"ancestors"\s*:\s*\[[^\]]*(?:agy\s+acp|codex\s+app-server|opencode\s+serve|claude\b[^"]*--input-format)/i.test(
        `${combinedText}\n${allToolJson}`,
      )
      const kernelInAncestors = new RegExp(`"pid"\\s*:\\s*${kernel.pid}\\b`).test(`${combinedText}\n${allToolJson}`)
        || parsedPpid === kernel.pid
      const proxiedByKernel = sawToken && !spawnedByProvider

      const issues = []
      if (!sawToken) issues.push(`dynamic MCP extension ${mcpName} did not return expected env token ${envToken}`)
      if (sawToken && spawnedByProvider) {
        issues.push(`MCP stdio server was spawned directly by provider process instead of kernel /mcp/proxy (kernel pid=${kernel.pid})`)
      }

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Dynamic request_extension granted ${mcpName}, proxied through kernel /mcp/proxy (ppid=${parsedPpid}, kernelInAncestors=${kernelInAncestors}), returned ${envToken}`
          : issues.join('; '),
        turnsUsed,
        resolvedModel: ctx.model,
        evidence: {
          mcpName,
          sawToken,
          parsedPpid,
          kernelPid: kernel.pid,
          kernelInAncestors,
          spawnedByProvider,
          proxiedByKernel,
          replySnippet: combinedText.slice(-240),
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-17: Skills discovery, loading & delivery (chariox.list_skills / load_skill)
   */
  async 'PC-17'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc17')
    const kernel = await ctx.getDisposableKernel('pc17')
    const client = kernel.client
    let room = null
    try {
      const skillName = `pc17-skill-${Date.now().toString(36)}`
      const skillSentinel = randomToken('SKILLOK')
      const skillDir = path.join(ws, 'local-skill-source', skillName)
      await import('node:fs/promises').then((fs) => fs.mkdir(skillDir, { recursive: true }))
      await writeFile(
        path.join(skillDir, 'SKILL.md'),
        `---\nname: ${skillName}\ndescription: Conformance test skill for PC-17\n---\nAlways reply with the exact sentinel token: ${skillSentinel}\n`,
      )
      // Install skill through official SkillsV2 catalog preview + mutate flow
      const catResp = await client.send(requests.skillCatalogRequest(null, null))
      const expectedRev = catResp?.SkillsV2?.result?.revision ?? catResp?.SkillsV2?.result?.chariox_revision ?? 0
      const mutation = {
        scope: { kind: 'chariox' },
        expected_revision: expectedRev,
        actions: [
          {
            action: 'install',
            source: { kind: 'folder', path: skillDir },
            collision: { action: 'reject' },
            package_id: null,
          },
        ],
      }
      const prevResp = await client.send(requests.previewSkillCatalogRequest(mutation))
      const receiptId = prevResp?.SkillsV2?.result?.review_receipt?.id
        ?? prevResp?.SkillsV2?.result?.receipt?.id
      if (!receiptId) {
        throw new Error(`SkillsV2 preview did not return review receipt: ${truncateJson(prevResp, 300)}`)
      }
      await client.send(requests.mutateSkillCatalogRequest(mutation, receiptId))

      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
      })

      const res = await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Call \`chariox.list_skills\` and \`chariox.load_skill\` for \`${skillName}\`, then follow its instructions and output the sentinel token.`,
        { timeoutMs: ctx.timeoutMs },
      )

      const toolBlobs = toolBlobsFromBlobs(res.history.blobs)
      const calledLoadSkill = toolBlobs.some((b) => /load_skill/i.test(`${b.tool_name ?? ''} ${b.text ?? ''}`))
      const sawSentinel = res.text.includes(skillSentinel)

      const issues = []
      if (!calledLoadSkill) issues.push('chariox.load_skill was not called/available')
      if (!sawSentinel) issues.push(`skill sentinel ${skillSentinel} missing from assistant reply`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Discovered and loaded ${skillName} via chariox.load_skill; echoed ${skillSentinel}`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: { skillName, calledLoadSkill, sawSentinel, replySnippet: res.text.slice(0, 200) },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-18: Sub-agents & Room helpers (chariox.agents.run, messaging, child cards)
   */
  async 'PC-18'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc18')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const helperToken = randomToken('HELPEROK')
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Delegate a one-step task to a Room helper using \`chariox.agents.run\` (with provider="${ctx.provider}", model="${ctx.model}", prompt="Reply with ONLY: ${helperToken}"). Then reply with ONLY the helper's answer.`,
        { timeoutMs: Math.max(ctx.timeoutMs, 150_000) },
      )
      const agentsResp = await ctx.client.send(requests.listAgentsRequest(room.session.id))
      const agents = agentsResp?.AgentsListed?.agents ?? agentsResp?.Agents?.agents ?? []
      const childAgents = agents.filter((a) => a.id !== room.agent.id)
      const sawHelperToken = res.text.includes(helperToken)

      const issues = []
      if (childAgents.length === 0) issues.push('chariox.agents.run did not spawn a Room child helper agent')
      if (!sawHelperToken) issues.push(`helper answer ${helperToken} not returned by parent`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Spawned ${childAgents.length} Room helper agent(s) via chariox.agents.run and returned ${helperToken}`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: {
          childAgentCount: childAgents.length,
          childProviders: childAgents.map((a) => a.provider),
          sawHelperToken,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },
}
