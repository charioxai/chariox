import { access, readFile, rm } from 'node:fs/promises'
import { execFile } from 'node:child_process'
import path from 'node:path'
import { promisify } from 'node:util'
import {
  createRoomWithAgent,
  createTempWorkspace,
  extractPromptIdFromSubmitResp,
  getProviderRun,
  getSessionState,
  linkProfilesOnKernel,
  makeTinyRedPngBase64,
  providerFamily,
  randomToken,
  readHistoryEntries,
  requests,
  sleep,
  startDrillKernel,
  submitPromptAndWait,
  truncateJson,
  unwrap,
  waitForAgentIdle,
  waitForKernelReady,
} from './provider-conformance-harness.mjs'

const execFileAsync = promisify(execFile)

function extractActiveInteractions(state) {
  return state?.active_interactions ?? state?.pending_interactions ?? state?.runtime_interactions ?? []
}

function getAgentRecord(state, agentId) {
  return (state?.agents ?? []).find((a) => a.id === agentId) ?? null
}

function extractNativeSessionId(run, provider) {
  if (!run) return null
  const fam = providerFamily(provider)
  const resume = run.resume_state ?? run.provider_resume_state ?? run
  if (fam === 'codex') return resume?.codex_thread_id ?? run.native_session_id ?? run.thread_id ?? null
  if (fam === 'claude') return resume?.claude_session_id ?? run.native_session_id ?? null
  if (fam === 'opencode') return resume?.opencode_session_id ?? run.native_session_id ?? null
  if (fam === 'antigravity') return resume?.antigravity_session_id ?? run.native_session_id ?? null
  return run.native_session_id ?? null
}

export const EXTENDED_CELLS = {
  /**
   * PC-19: Prompt attachments, Web Notes & tool-result images
   */
  async 'PC-19'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc19')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const textToken = randomToken('ATTACH_TXT')
      const noteToken = randomToken('NOTE_CTX')
      const pngBase64 = makeTinyRedPngBase64()
      const textBase64 = Buffer.from(`Conformance text attachment token: ${textToken}\n`, 'utf8').toString('base64')
      const notePayload = JSON.stringify({
        quote: `Selected text with token: ${noteToken}`,
        comment: `Include the exact token ${noteToken} in your reply.`,
      })
      const noteBase64 = Buffer.from(notePayload, 'utf8').toString('base64')

      const attachments = [
        {
          url: `data:image/png;base64,${pngBase64}`,
          mime: 'image/png',
          filename: 'red-pixel.png',
          contents_base64: pngBase64,
        },
        {
          url: `data:text/plain;base64,${textBase64}`,
          mime: 'text/plain',
          filename: 'token.txt',
          contents_base64: textBase64,
        },
        {
          url: `data:application/vnd.chariox.note+json;base64,${noteBase64}`,
          mime: 'application/vnd.chariox.note+json',
          filename: 'pc19-note.json',
          contents_base64: noteBase64,
        },
      ]

      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Look at the attached image, text file, and note. Reply with: (1) the dominant color of the image (one word), (2) the exact ATTACH_TXT token from token.txt, and (3) the exact NOTE_CTX token from the note.',
        { attachments, timeoutMs: ctx.timeoutMs },
      )

      const sawRed = /\bred\b/i.test(res.text)
      const sawTextToken = res.text.includes(textToken)
      const sawNoteToken = res.text.includes(noteToken)
      const userPrompt = res.history.blobs.filter((b) => b.kind === 'user_prompt').map((b) => b.text).join('\n')
      const noteNotPrepended = !userPrompt.includes('<user-notes>')

      const issues = []
      if (!sawRed) issues.push('model did not identify attached red PNG image')
      if (!sawTextToken) issues.push(`model did not read text attachment token ${textToken}`)
      if (!sawNoteToken) issues.push(`model did not read Web Note token ${noteToken}`)
      if (!noteNotPrepended) issues.push('Web Note <user-notes> leaked into visible user prompt text')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? 'PNG image, text attachment, and Web Note all delivered cleanly without polluting visible history'
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: { sawRed, sawTextToken, sawNoteToken, noteNotPrepended, replySnippet: res.text.slice(0, 200) },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-20: Operational history & resume after cold kernel restart
   * ALWAYS runs on a fresh disposable L18.2 drill kernel (NEVER restarts shared/lanes kernel!).
   */
  async 'PC-20'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc20')
    const drillRoot = path.join(ctx.tempRoot, `pc20-kernel-${Date.now()}`)
    const charioxHome = path.join(drillRoot, 'chariox-home')
    const fixedDaemonId = `pc20-restart-${process.pid}-${Date.now()}`
    let k1 = null
    let k2 = null
    try {
      k1 = await startDrillKernel({
        kernelBinary: ctx.drillKernelBinary,
        tempRoot: drillRoot,
        charioxHome,
        workspace: ws,
        daemonId: fixedDaemonId,
      })
      const linked = await linkProfilesOnKernel(k1.client, ctx.linkProfiles, ctx.claudeTokenFile)
      const fam = providerFamily(ctx.provider)
      const acct = linked[fam] ?? 'default'

      const room = await createRoomWithAgent(k1.client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: acct,
        model: ctx.model,
        effort: ctx.effort,
      })
      const restartToken = randomToken('PC20RESTART')
      await submitPromptAndWait(
        k1.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Memorize this exact token across restarts: ${restartToken}. Reply with ONLY: SAVED`,
        { timeoutMs: ctx.timeoutMs },
      )
      const runBefore = await getProviderRun(k1.client, room.providerRun.id)
      const nativeIdBefore = extractNativeSessionId(runBefore, ctx.provider)
      const sessionId = room.session.id
      const agentId = room.agent.id
      const port = k1.port

      // Cold stop drill kernel 1 (NEVER touches shared kernel)
      await k1.stop()
      k1 = null
      await sleep(1_000)

      // Cold restart drill kernel 2 on the exact same CHARIOX_HOME and CHARIOX_DAEMON_ID.
      // Do NOT manually launch a fresh provider run: SubmitPrompt on the restored agent
      // automatically relaunches using the persisted resume state.
      k2 = await startDrillKernel({
        kernelBinary: ctx.drillKernelBinary,
        tempRoot: drillRoot,
        charioxHome,
        workspace: ws,
        kernelPort: port,
        daemonId: fixedDaemonId,
      })
      if (ctx.claudeTokenFile) {
        await import('./provider-conformance-harness.mjs').then((h) =>
          h.ensureDisposableVaultUnlocked(k2.client, 'drill-vault-passphrase-12345').catch(() => {}),
        )
      }
      const att2 = unwrap(
        await k2.client.send(requests.attachToSessionRequest(sessionId, `pc20-reattach-${Date.now()}`)),
        'SessionAttached',
      ).attachment

      const t2Sub = await k2.client.send(
        requests.submitPromptRequest(
          sessionId,
          att2.id,
          agentId,
          'What was the exact PC20RESTART token you memorized before the kernel restart? Reply with ONLY that token.',
          [],
        ),
      )
      const t2PromptId = extractPromptIdFromSubmitResp(t2Sub)
      // On cold restart, the provider run relaunches asynchronously; wait until Turn 2
      // produces output (or settles with an error) and active_prompt clears.
      const t2Deadline = Date.now() + ctx.timeoutMs
      let t2History = null
      let t2Text = ''
      let t2SawWorking = false
      let t2Errors = ''
      while (Date.now() < t2Deadline) {
        await k2.client.send(requests.pumpTerminalOutputRequest(sessionId, att2.id)).catch(() => {})
        const st = await getSessionState(k2.client, sessionId)
        const active = st?.active_prompt ?? null
        if (active) t2SawWorking = true
        t2History = await readHistoryEntries(k2.client, sessionId, agentId)
        const t2Blobs = t2History.blobs.filter((b) => t2PromptId && b.prompt_id === t2PromptId)
        t2Text = t2Blobs
          .filter((b) => String(b.kind).toLowerCase().includes('output') || String(b.kind).toLowerCase().includes('assistant'))
          .map((b) => b.text)
          .join('')
        t2Errors = t2Blobs
          .filter((b) => String(b.kind).toLowerCase().includes('error'))
          .map((b) => b.text)
          .join('; ')
        const t2Turn = t2History.turns.find((t) => t.prompt_id === t2PromptId)
        const t2Done = Boolean(t2Turn?.outcome || t2Text.length > 0 || t2Errors.length > 0)
        if (!active && t2Done) break
        await sleep(600)
      }
      const stateAfter = await getSessionState(k2.client, sessionId)
      const activeRunIdAfter = getAgentRecord(stateAfter, agentId)?.active_provider_run_id
        ?? stateAfter?.active_provider_run_id
        ?? null
      const runAfter = activeRunIdAfter ? await getProviderRun(k2.client, activeRunIdAfter).catch(() => null) : null
      const nativeIdAfter = extractNativeSessionId(runAfter, ctx.provider)

      const recalled = t2Text.includes(restartToken)
      const preservedSession = Boolean(nativeIdBefore && nativeIdAfter && nativeIdBefore === nativeIdAfter)

      await k2.client.send(requests.endSessionRequest(sessionId)).catch(() => {})

      const issues = []
      if (!recalled) issues.push(`turn 2 after cold kernel restart did not recall ${restartToken}${t2Errors ? ` (errors: ${t2Errors.slice(0, 160)})` : ''}`)
      if (nativeIdBefore && nativeIdAfter && nativeIdBefore !== nativeIdAfter) {
        issues.push(`native session ID changed across restart (${nativeIdBefore} -> ${nativeIdAfter})`)
      }

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Recalled ${restartToken} after cold kernel restart (nativeSessionId=${nativeIdAfter ?? nativeIdBefore ?? 'verified'})`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: {
          recalled,
          nativeIdBefore,
          nativeIdAfter,
          preservedSession,
          t2PromptId,
          t2SawWorking,
          t2TurnsCount: (t2History?.turns ?? []).length,
          t2Errors: t2Errors.slice(0, 200),
          replySnippet: t2Text.slice(-150),
        },
      }
    } finally {
      if (k1) await k1.stop()
      if (k2) await k2.stop()
      await rm(drillRoot, { recursive: true, force: true }).catch(() => {})
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-21: Live hot-reload handover (SIGUSR2)
   * ALWAYS runs on a fresh disposable drill kernel (never signals an existing kernel).
   */
  async 'PC-21'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc21')
    const drillRoot = path.join(ctx.tempRoot, `pc21-kernel-${Date.now()}`)
    const charioxHome = path.join(drillRoot, 'chariox-home')
    let k = null
    try {
      k = await startDrillKernel({
        kernelBinary: ctx.drillKernelBinary,
        tempRoot: drillRoot,
        charioxHome,
        workspace: ws,
      })
      const linked = await linkProfilesOnKernel(k.client, ctx.linkProfiles, ctx.claudeTokenFile)
      const fam = providerFamily(ctx.provider)
      const acct = linked[fam] ?? 'default'

      const room = await createRoomWithAgent(k.client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: acct,
        model: ctx.model,
        effort: ctx.effort,
      })
      const token = randomToken('PC21HOT')
      const countHotReloadReceives = async () => {
        try {
          const fs = await import('node:fs/promises')
          const files = (await fs.readdir(k.logsDir)).filter((f) => f.endsWith('.ndjson'))
          let count = 0
          for (const f of files) {
            const raw = await readFile(path.join(k.logsDir, f), 'utf8').catch(() => '')
            for (const line of raw.split('\n')) {
              if (line.includes('"hot_reload.receive"')) count += 1
            }
          }
          return count
        } catch {
          return 0
        }
      }
      const receivesBefore = await countHotReloadReceives()

      const markerFile = path.join(ws, 'pc21-done.txt')
      const sub = await k.client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          `You MUST execute a real shell command right now: \`sleep 15 && echo ${token} > ${markerFile} && cat ${markerFile}\`. Wait for the shell command to finish and then reply with ONLY ${token}.`,
          [],
        ),
      )
      const promptId = extractPromptIdFromSubmitResp(sub)
      await sleep(3_500)

      // Confirm the turn is STILL genuinely active before requesting hot reload
      const statePreReload = await getSessionState(k.client, room.session.id)
      const wasActiveBeforeReload = Boolean(statePreReload?.active_prompt)

      // Request an in-place hot reload via RestartKernel (same safe-point path as SIGUSR2, on the disposable drill kernel)
      const pidBefore = k.pid
      const reloadRequestedAt = Date.now()
      let restartReply = null
      let restartError = null
      try {
        restartReply = await k.client.send({ RestartKernel: {} })
      } catch (err) {
        restartError = err?.message ?? String(err)
      }
      const reloadAnsweredMs = Date.now() - reloadRequestedAt

      // Wait for hot_reload.receive to appear (up to 25s) if RestartKernel was accepted
      let receivesAfter = receivesBefore
      let reloadCompletedMs = null
      if (restartReply?.KernelRestarting) {
        const reloadDeadline = Date.now() + 25_000
        while (Date.now() < reloadDeadline) {
          receivesAfter = await countHotReloadReceives()
          if (receivesAfter > receivesBefore) {
            reloadCompletedMs = Date.now() - reloadRequestedAt
            break
          }
          await sleep(250)
        }
      }

      await waitForKernelReady(k.kernelUrl, k.env, 25_000)
      const freshClient = new (await import('./provider-conformance-harness.mjs')).LocalIpcClient(
        k.kernelUrl,
        { localAuthEnvironment: k.env },
      )
      try {
        const att = unwrap(
          await freshClient.send(requests.attachToSessionRequest(room.session.id, `pc21-post-${Date.now()}`)),
          'SessionAttached',
        ).attachment
        // Wait for the handed-over turn to finish (even if active_prompt takes a beat to adopt)
        const postDeadline = Date.now() + Math.min(ctx.timeoutMs, 45_000)
        let activeRightAfterReload = false
        let fileWritten = false
        let history = null
        let state = null
        let fullText = ''
        while (Date.now() < postDeadline) {
          await freshClient.send(requests.pumpTerminalOutputRequest(room.session.id, att.id)).catch(() => {})
          state = await getSessionState(freshClient, room.session.id)
          const active = Boolean(state?.active_prompt)
          if (active) activeRightAfterReload = true
          history = await readHistoryEntries(freshClient, room.session.id, room.agent.id)
          fullText = history.blobs.map((b) => b.text).join('')
          fileWritten = (await readFile(markerFile, 'utf8').catch(() => '')).includes(token)
          const turnObj = history.turns.find((t) => t.prompt_id === promptId)
          if (!active && (fileWritten || turnObj?.outcome)) break
          await sleep(500)
        }
        const survivedUninterrupted = fullText.includes(token) && fileWritten
        const outcome = state?.last_completed_turn?.outcome?.kind
          ?? history?.turns?.find((t) => t.prompt_id === promptId)?.outcome?.kind
          ?? null
        const stillSamePid = k.child.exitCode === null && k.pid === pidBefore
        const hotReloadExecuted = receivesAfter > receivesBefore
        const readHotReloadLogs = async () => {
          try {
            const fs = await import('node:fs/promises')
            const files = (await fs.readdir(k.logsDir)).filter((f) => f.endsWith('.ndjson'))
            const matched = []
            for (const f of files) {
              const raw = await readFile(path.join(k.logsDir, f), 'utf8').catch(() => '')
              for (const line of raw.split('\n')) {
                if (line.includes('hot_reload')) matched.push(line.slice(0, 600))
              }
            }
            return matched.slice(-10)
          } catch {
            return []
          }
        }
        const hotReloadLogs = await readHotReloadLogs()
        // Parse the hot_reload.receive entry to verify the kernel actually handed over >=1 provider run
        let handedOverProviderRuns = []
        for (const line of hotReloadLogs) {
          if (!line.includes('"hot_reload.receive"')) continue
          try {
            const parsed = JSON.parse(line)
            if (Array.isArray(parsed.provider_runs)) handedOverProviderRuns = parsed.provider_runs
          } catch {
            const m = /"provider_runs"\s*:\s*\[([^\]]*)\]/.exec(line)
            if (m && m[1].trim().length > 0) {
              handedOverProviderRuns = m[1].split(',').map((s) => s.replace(/["\s]/g, '')).filter(Boolean)
            }
          }
        }
        const handedOverMidTurn = hotReloadExecuted
          && wasActiveBeforeReload
          && handedOverProviderRuns.length > 0
          && survivedUninterrupted

        await freshClient.send(requests.endSessionRequest(room.session.id)).catch(() => {})

        const issues = []
        if (!wasActiveBeforeReload) issues.push('turn was not active when RestartKernel was sent')
        if (!restartReply?.KernelRestarting) {
          issues.push(`RestartKernel refused during active ${ctx.provider} turn: ${restartError ?? truncateJson(restartReply, 180)}`)
        }
        if (!hotReloadExecuted) {
          issues.push(`hot_reload.receive did not increment (${receivesBefore} -> ${receivesAfter}); in-place exec did not complete`)
        }
        if (!stillSamePid) issues.push(`drill kernel did not stay on same PID ${pidBefore} across hot reload`)
        if (hotReloadExecuted && handedOverProviderRuns.length === 0) {
          issues.push(`hot_reload.receive handed over 0 provider_runs (${ctx.provider} lacks live turn handover in hot_reload.rs)`)
        }
        if (!survivedUninterrupted) {
          issues.push(`active ${ctx.provider} turn did not survive hot-reload handover (fileWritten=${fileWritten}, outcome=${outcome ?? 'interrupted'})`)
        }

        return {
          status: issues.length === 0 ? 'PASS' : 'FAIL',
          reason: issues.length === 0
            ? `Active ${ctx.provider} turn handed over mid-flight across in-place hot reload (pid=${pidBefore}, provider_runs=${handedOverProviderRuns.join(',')}, answered in ${reloadAnsweredMs}ms) and delivered ${token}`
            : issues.join('; '),
          turnsUsed: 1,
          resolvedModel: ctx.model,
          evidence: {
            pidBefore,
            stillSamePid,
            wasActiveBeforeReload,
            activeRightAfterReload,
            reloadAnsweredMs,
            reloadCompletedMs,
            receivesBefore,
            receivesAfter,
            hotReloadExecuted,
            handedOverProviderRuns,
            handedOverMidTurn,
            fileWritten,
            restartError,
            promptId,
            survivedUninterrupted,
            outcome,
            hotReloadLogs,
          },
        }
      } finally {
        await freshClient.close?.().catch(() => {})
      }
    } finally {
      if (k) await k.stop()
      await rm(drillRoot, { recursive: true, force: true }).catch(() => {})
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-22: External session discovery & live external-turn parity
   */
  async 'PC-22'(ctx) {
    const fam = providerFamily(ctx.provider)
    try {
      await ctx.client.send({ RefreshExternalProviderSessions: { provider: fam } }).catch(() => {})
      const listResp = await ctx.client.send({
        ListExternalProviderSessions: { provider: fam, limit: 10 },
      })
      const listed = listResp?.ExternalProviderSessionsListed ?? listResp?.ExternalProviderSessions ?? null
      const sessions = listed?.page?.sessions ?? []
      const rpcSucceeded = Boolean(listed)

      const sample = sessions[0] ?? null
      if (!rpcSucceeded) {
        return {
          status: 'FAIL',
          reason: `ListExternalProviderSessions failed for ${fam}: ${truncateJson(listResp)}`,
          turnsUsed: 0,
          resolvedModel: ctx.model,
          evidence: { provider: fam, discoveredCount: 0 },
        }
      }

      return {
        status: 'N/A',
        reason: `ListExternalProviderSessions succeeded for ${fam} (${sessions.length} session(s) discovered), but live ImportExternalProviderSession transcript parity and external-turn prompt deduplication require an external session fixture`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: {
          provider: fam,
          discoveredCount: sessions.length,
          sampleId: sample?.external_session_id ?? sample?.id ?? null,
          sampleTitle: sample?.title ? String(sample.title).slice(0, 80) : null,
          importParityVerified: false,
        },
      }
    } catch (error) {
      return {
        status: 'FAIL',
        reason: `External session discovery threw error for ${fam}: ${error.message}`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { error: error.message },
      }
    }
  },

  /**
   * PC-23: Context switching (intra-provider & cross-provider handoff) & thread transfer / checkpoints
   */
  async 'PC-23'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc23')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const marker = randomToken('PC23CTX')
      await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Remember this exact context marker for later turns: ${marker}. Reply ONLY: NOTED`,
        { timeoutMs: ctx.timeoutMs },
      )
      const run1 = await getProviderRun(ctx.client, room.providerRun.id)
      const nativeId1 = extractNativeSessionId(run1, ctx.provider)

      // 1. Intra-provider model/effort switch (same provider + same account)
      const targetModel = ctx.altModel ?? ctx.model
      const targetEffort = ctx.altEffort ?? ctx.effort
      await ctx.client.send(
        requests.updateAgentProfileRequest({
          sessionId: room.session.id,
          agentId: room.agent.id,
          model: targetModel,
          effort: targetEffort,
        }),
      )
      const t2 = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'What was the exact PC23CTX marker from turn 1? Reply with ONLY that marker.',
        { timeoutMs: ctx.timeoutMs },
      )
      const intraRecalled = t2.text.includes(marker)

      // 2. Cross-provider switch to peer provider (if available on kernel)
      let crossRecalled = null
      let crossPeer = ctx.switchPeerProvider ?? null
      if (crossPeer && providerFamily(crossPeer) !== providerFamily(ctx.provider)) {
        await ctx.client.send(
          requests.updateAgentProfileRequest({
            sessionId: room.session.id,
            agentId: room.agent.id,
            provider: crossPeer,
            accountProfile: ctx.switchPeerAccount ?? null,
            model: ctx.switchPeerModel ?? null,
            effort: ctx.switchPeerEffort ?? null,
          }),
        )
        const t3 = await submitPromptAndWait(
          ctx.client,
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Without using any tools, what was the exact PC23CTX marker from turn 1? Reply with ONLY that marker.',
          { timeoutMs: ctx.timeoutMs },
        )
        crossRecalled = t3.text.includes(marker)
      }

      const issues = []
      if (!intraRecalled) issues.push(`intra-provider switch (${ctx.model} -> ${targetModel}) lost context marker ${marker}`)
      if (crossRecalled === false) issues.push(`cross-provider switch (${ctx.provider} -> ${crossPeer}) failed to hand off ${marker}`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Intra-provider switch recalled ${marker}; cross-provider (${ctx.provider}->${crossPeer ?? 'skipped'})=${crossRecalled}`
          : issues.join('; '),
        turnsUsed: crossRecalled === null ? 2 : 3,
        resolvedModel: targetModel,
        evidence: {
          nativeId1,
          targetModel,
          targetEffort,
          intraRecalled,
          crossPeer,
          crossRecalled,
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-24: Account sign-in, auth status, logout & login-copy safety
   * Never logs out or mutates real shared accounts! Tests safe status projection + disposable profile login start/cancel.
   */
  async 'PC-24'(ctx) {
    const fam = providerFamily(ctx.provider)
    const profilesResp = unwrap(
      await ctx.client.send(requests.listProviderAccountProfilesRequest(fam)),
      'ProviderAccountProfilesListed',
    )
    const profiles = profilesResp.profiles ?? []
    const activeProfile = profiles.find((p) => p.profile_id === ctx.accountProfile)
      ?? profiles.find((p) => p.auth_state === 'authenticated')
      ?? profiles[0]
    const authStatusResp = activeProfile
      ? await ctx.client.send(requests.getProviderAuthStatusRequest(fam, activeProfile.profile_id)).catch(() => null)
      : null
    const authStatus = authStatusResp?.ProviderAuthStatus?.status ?? null
    const detectedVersion = activeProfile?.detected_provider_version ?? authStatus?.detected_version ?? null
    const rawJson = JSON.stringify({ profiles, authStatus })
    const leaksSecrets = /sk-ant-|oauth_token|refresh_token|access_token|Bearer\s+/i.test(rawJson)

    // Test official login flow start + immediate cancel on a disposable drill kernel profile (never touches real credentials!)
    let loginStarted = false
    let loginCancelled = false
    let loginError = null
    const kernel = await ctx.getDisposableKernel('pc24')
    try {
      const created = await kernel.client.send(requests.createProviderAccountProfileRequest(fam, `pc24-login-${Date.now()}`))
      const tempProfileId = created?.ProviderAccountProfile?.profile?.profile_id
        ?? created?.ProviderAccountProfileCreated?.profile?.profile_id
        ?? null
      if (tempProfileId) {
        const startResp = await kernel.client.send(requests.startProviderLoginRequest(fam, tempProfileId))
        const loginId = startResp?.ProviderLoginStarted?.login?.login_id
          ?? startResp?.ProviderLoginStarted?.login?.id
          ?? startResp?.ProviderLoginStarted?.login_id
          ?? startResp?.ProviderLoginStatus?.login?.login_id
          ?? null
        if (loginId) {
          loginStarted = true
          await kernel.client.send(requests.cancelProviderLoginRequest(loginId)).catch(() => {})
          loginCancelled = true
        } else {
          loginError = truncateJson(startResp, 220)
        }
      }
    } catch (error) {
      loginError = error.message
    }

    const issues = []
    if (!activeProfile || activeProfile.auth_state !== 'authenticated') {
      issues.push(`no authenticated ${fam} profile found`)
    }
    if (!detectedVersion) {
      issues.push(`detected_provider_version missing for ${fam}`)
    }
    if (leaksSecrets) issues.push('ListProviderAccountProfiles leaked secret-shaped strings')
    if (!loginStarted) issues.push(`StartProviderLogin did not start official login flow for ${fam}: ${loginError ?? 'no login_id'}`)

    return {
      status: issues.length === 0 ? 'PASS' : 'FAIL',
      reason: issues.length === 0
        ? `Auth status safe (${detectedVersion}), zero secret leaks, Start/CancelProviderLogin worked`
        : issues.join('; '),
      turnsUsed: 0,
      resolvedModel: ctx.model,
      evidence: {
        profileId: activeProfile?.profile_id ?? null,
        authState: activeProfile?.auth_state ?? null,
        detectedVersion,
        leaksSecrets,
        loginStarted,
        loginCancelled,
        loginError,
      },
    }
  },

  /**
   * PC-25: Multiple isolated accounts per provider
   */
  async 'PC-25'(ctx) {
    const fam = providerFamily(ctx.provider)
    const kernel = await ctx.getDisposableKernel('pc25')
    const client = kernel.client
    try {
      const labelA = `pc25-acct-a-${Date.now().toString(36)}`
      const labelB = `pc25-acct-b-${Date.now().toString(36)}`
      const respA = await client.send(requests.createProviderAccountProfileRequest(fam, labelA))
      const respB = await client.send(requests.createProviderAccountProfileRequest(fam, labelB))
      const idA = respA?.ProviderAccountProfile?.profile?.profile_id
        ?? respA?.ProviderAccountProfileCreated?.profile?.profile_id
        ?? null
      const idB = respB?.ProviderAccountProfile?.profile?.profile_id
        ?? respB?.ProviderAccountProfileCreated?.profile?.profile_id
        ?? null

      const listed = unwrap(
        await client.send(requests.listProviderAccountProfilesRequest(fam)),
        'ProviderAccountProfilesListed',
      ).profiles ?? []

      const foundA = listed.find((p) => p.profile_id === idA)
      const foundB = listed.find((p) => p.profile_id === idB)

      // Verify starting a login on profile B does NOT collide with or overwrite profile A / default profile
      let secondLoginOk = false
      let secondLoginErr = null
      if (idB) {
        try {
          const st = await client.send(requests.startProviderLoginRequest(fam, idB))
          const loginId = st?.ProviderLoginStarted?.login?.login_id
            ?? st?.ProviderLoginStarted?.login?.id
            ?? st?.ProviderLoginStarted?.login_id
            ?? null
          if (loginId) {
            secondLoginOk = true
            await client.send(requests.cancelProviderLoginRequest(loginId)).catch(() => {})
          } else {
            secondLoginErr = truncateJson(st, 200)
          }
        } catch (err) {
          secondLoginErr = err.message
        }
      }

      // Clean up temporary profiles
      if (idA) await client.send(requests.removeProviderAccountProfileRequest(fam, idA)).catch(() => {})
      if (idB) await client.send(requests.removeProviderAccountProfileRequest(fam, idB)).catch(() => {})

      const issues = []
      if (!idA || !idB || idA === idB) issues.push(`failed to create 2 distinct profiles (idA=${idA}, idB=${idB})`)
      if (!foundA || !foundB) issues.push('created profiles not both visible in ListProviderAccountProfiles')
      if (!secondLoginOk) issues.push(`second account login flow failed or collided: ${secondLoginErr ?? 'no login_id'}`)

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Created 2 isolated ${fam} profiles (${idA}, ${idB}) and started isolated login on second profile without collision`
          : issues.join('; '),
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { idA, idB, totalProfiles: listed.length, secondLoginOk, secondLoginErr },
      }
    } catch (error) {
      return {
        status: 'FAIL',
        reason: `Multi-account isolation check threw: ${error.message}`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { error: error.message },
      }
    }
  },

  /**
   * PC-26: Account copy between kernels (CopyProviderAccountToKernel / portability preflight)
   */
  async 'PC-26'(ctx) {
    const fam = providerFamily(ctx.provider)
    try {
      const preflightResp = await ctx.client.send(
        requests.preflightProviderAccountPortabilityRequest(
          {
            kind: 'selected',
            accounts: [{ provider: fam, accountProfile: ctx.accountProfile ?? 'default' }],
          },
          'empty',
        ),
      ).catch((err) => ({ Error: err.message }))

      const offersResp = await ctx.client.send(requests.listProviderAccountCopyOffersRequest()).catch((err) => ({ Error: err.message }))

      // Check kernel account-copy capability via Preflight + ListOffers.
      // Single-kernel drills cannot perform a live two-kernel CopyProviderAccountToKernel round-trip,
      // so we FAIL if preflight or offers fail and otherwise report N/A naming the missing two-kernel copy.
      const preflightOk = Boolean(preflightResp && !preflightResp.Error)
      const offersOk = Boolean(offersResp && !offersResp.Error)

      const issues = []
      if (!offersOk) issues.push(`ListProviderAccountCopyOffers failed: ${truncateJson(offersResp, 200)}`)
      if (!preflightOk) issues.push(`PreflightProviderAccountPortability failed: ${truncateJson(preflightResp, 200)}`)

      if (issues.length > 0) {
        return {
          status: 'FAIL',
          reason: issues.join('; '),
          turnsUsed: 0,
          resolvedModel: ctx.model,
          evidence: {
            provider: fam,
            preflightOk,
            offersOk,
            preflightSummary: truncateJson(preflightResp, 260),
            offersSummary: truncateJson(offersResp, 200),
          },
        }
      }

      return {
        status: 'N/A',
        reason: `Preflight and copy offers succeeded for ${fam}, but single-kernel drill does not execute a live two-kernel CopyProviderAccountToKernel round-trip (verify with two-kernel account-copy drill)`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: {
          provider: fam,
          preflightOk,
          offersOk,
          preflightSummary: truncateJson(preflightResp, 260),
          offersSummary: truncateJson(offersResp, 200),
        },
      }
    } catch (error) {
      return {
        status: 'FAIL',
        reason: `Account copy preflight failed: ${error.message}`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { error: error.message },
      }
    }
  },

  /**
   * PC-27: Usage meters, per-turn token accounting & usage-limit auto-resume
   */
  async 'PC-27'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc27')
    const fam = providerFamily(ctx.provider)
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Reply with ONLY: USAGE_OK',
        { timeoutMs: ctx.timeoutMs },
      )

      const agentUsageResp = await ctx.client.send({
        GetAgentUsageSnapshot: { session_id: room.session.id, agent_id: room.agent.id },
      }).catch((err) => ({ Error: err.message }))
      const sessionUsageResp = await ctx.client.send(requests.getSessionUsageRequest(room.session.id)).catch((err) => ({ Error: err.message }))
      const providerUsageResp = await ctx.client.send({ GetProviderUsageSnapshot: {} }).catch((err) => ({ Error: err.message }))

      const profilesResp = unwrap(
        await ctx.client.send(requests.listProviderAccountProfilesRequest(fam)),
        'ProviderAccountProfilesListed',
      )
      const prof = (profilesResp.profiles ?? []).find((p) => p.profile_id === ctx.accountProfile)
        ?? (profilesResp.profiles ?? []).find((p) => p.auth_state === 'authenticated')
      const usage = prof?.usage ?? null
      const meters = usage?.meters ?? []
      const hasManagementUrl = Boolean(usage?.management_url)
      const hasMeters = meters.length > 0

      // Check per-turn token accounting (model_usage or non-zero input/output tokens)
      const usageJson = JSON.stringify({ agentUsageResp, sessionUsageResp })
      const hasModelUsage = /"input_tokens"\s*:\s*[1-9]|"output_tokens"\s*:\s*[1-9]|"total_tokens"\s*:\s*[1-9]|"model_usage"\s*:\s*\{[^}]+/.test(usageJson)

      const issues = []
      if (!hasMeters && !hasManagementUrl) {
        issues.push(`no account usage meters and no management_url for ${fam} (availability=${usage?.availability ?? 'none'})`)
      }
      if (!hasModelUsage) {
        issues.push(`per-turn token/model_usage accounting missing or zero after completed turn for ${fam}`)
      }

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Usage meters (${meters.length}, availability=${usage?.availability}) and per-turn token accounting populated`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          availability: usage?.availability ?? null,
          source: usage?.source ?? null,
          managementUrl: usage?.management_url ?? null,
          meterCount: meters.length,
          hasModelUsage,
          agentUsageSnippet: truncateJson(agentUsageResp, 220),
          providerUsageOk: Boolean(providerUsageResp && !providerUsageResp.Error),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-28: Model catalog, model/effort switching (idle & mid-turn)
   */
  async 'PC-28'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc28')
    const catalogResp = unwrap(
      await ctx.client.send(requests.getProviderCatalogRequest({ force_refresh: false })),
      'ProviderCatalog',
    )
    const catalog = catalogResp.catalog ?? {}
    const providerEntry = (catalog.all ?? []).find((p) => p.id === ctx.provider || p.id === providerFamily(ctx.provider))
    const modelCount = providerEntry?.models ? Object.keys(providerEntry.models).length : 0

    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      // 1. Invalid model must be refused (never silent fallback)
      let invalidRefused = false
      try {
        const bad = await ctx.client.send(
          requests.updateAgentProfileRequest({
            sessionId: room.session.id,
            agentId: room.agent.id,
            model: 'nonexistent-conformance-model-9999',
          }),
        )
        invalidRefused = Boolean(bad?.Error || !bad?.AgentProfileUpdated)
      } catch {
        invalidRefused = true
      }

      // 2. Idle switch to altModel / altEffort
      const targetModel = ctx.altModel ?? ctx.model
      const targetEffort = ctx.altEffort ?? ctx.effort
      const idleUpdate = await ctx.client.send(
        requests.updateAgentProfileRequest({
          sessionId: room.session.id,
          agentId: room.agent.id,
          model: targetModel,
          effort: targetEffort,
        }),
      )
      const idleApplies = idleUpdate?.AgentProfileUpdated?.applies ?? null
      const t1 = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        'Reply with ONLY: SWITCH_OK',
        { timeoutMs: ctx.timeoutMs },
      )
      const agentAfterIdle = getAgentRecord(t1.state, room.agent.id)
      const idleSwitched = agentAfterIdle?.model === targetModel || String(agentAfterIdle?.model ?? '').includes(targetModel)

      // 3. Mid-turn effort switch
      const slowResp = await ctx.client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Run shell command `sleep 6` and reply ONLY: MIDTURN_OK',
          [],
        ),
      )
      await sleep(2_000)
      const midUpdate = await ctx.client.send(
        requests.updateAgentProfileRequest({
          sessionId: room.session.id,
          agentId: room.agent.id,
          effort: ctx.effort,
        }),
      )
      const midApplies = midUpdate?.AgentProfileUpdated?.applies ?? Object.keys(midUpdate ?? {})[0] ?? null
      await waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
        timeoutMs: ctx.timeoutMs,
      })

      const issues = []
      if (modelCount === 0) issues.push(`catalog returned 0 models for ${ctx.provider}`)
      if (!invalidRefused) issues.push('invalid model ID was not refused')
      if (!idleSwitched) issues.push(`idle model switch to ${targetModel} did not stick (got ${agentAfterIdle?.model})`)
      if (!midApplies) issues.push('mid-turn UpdateAgentProfile failed to return applies mode')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Catalog (${modelCount} models), invalid-model refusal, idle switch (${targetModel}/${targetEffort}, applies=${idleApplies}), and mid-turn switch (applies=${midApplies}) all passed`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: agentAfterIdle?.model ?? targetModel,
        evidence: {
          modelCount,
          invalidRefused,
          idleApplies,
          idleSwitched,
          midApplies,
          slowPromptSubmitted: Boolean(slowResp?.PromptSubmitted),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-29: Agent deadlines, durable wakes & utility/goal turns
   */
  async 'PC-29'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc29')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      // 1. Durable timer wake
      const wakeToken = randomToken('WAKEOK')
      const wakeRes = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Call \`chariox.events.timer\` with duration_seconds=3 and prompt="Wake up now", then call \`chariox.events.yield\` and end your turn. When woken by the timer, reply with ONLY: ${wakeToken}.`,
        { timeoutMs: ctx.timeoutMs },
      )
      // Wait up to 20s for the timer wake turn to fire and settle
      let wokeAndCompleted = wakeRes.text.includes(wakeToken)
      if (!wokeAndCompleted) {
        const wakeDeadline = Date.now() + 25_000
        while (Date.now() < wakeDeadline) {
          await sleep(1_500)
          await ctx.client.send(requests.pumpTerminalOutputRequest(room.session.id, room.attachment.id)).catch(() => {})
          const hist = await readHistoryEntries(ctx.client, room.session.id, room.agent.id)
          if (hist.blobs.map((b) => b.text).join('\n').includes(wakeToken)) {
            wokeAndCompleted = true
            break
          }
        }
      }

      // 2. Agent deadline enforcement
      await ctx.client.send(
        requests.submitPromptRequest(
          room.session.id,
          room.attachment.id,
          room.agent.id,
          'Run shell command `sleep 25` and then reply DONE.',
          [],
        ),
      )
      await sleep(2_000)
      const deadlineTs = Date.now() + 3_000
      await ctx.client.send(requests.setAgentDeadlineRequest(room.session.id, room.agent.id, deadlineTs))
      await waitForAgentIdle(ctx.client, room.session.id, room.attachment.id, room.agent.id, {
        timeoutMs: 25_000,
      })
      await sleep(1_500)

      let postDeadlineRefused = false
      try {
        const after = await ctx.client.send(
          requests.submitPromptRequest(room.session.id, room.attachment.id, room.agent.id, 'Should be refused after deadline', []),
        )
        postDeadlineRefused = Boolean(after?.Error || !after?.PromptSubmitted)
      } catch {
        postDeadlineRefused = true
      }

      const issues = []
      if (!wokeAndCompleted) issues.push(`durable timer wake did not fire/complete with ${wakeToken}`)
      if (!postDeadlineRefused) issues.push('prompt submitted after expired SetAgentDeadline was not refused')

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Durable timer wake delivered ${wakeToken}; SetAgentDeadline stopped active turn and refused post-deadline prompt`
          : issues.join('; '),
        turnsUsed: 2,
        resolvedModel: ctx.model,
        evidence: { wokeAndCompleted, postDeadlineRefused },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-30: Native TUI mode (chariox <provider>, client_interface = native_tui)
   */
  async 'PC-30'(ctx) {
    const fam = providerFamily(ctx.provider)
    const launcherPath = path.join(ctx.repoRoot, `apps/cli/src/native-tui/${fam}.ts`)
    let hasLauncherSource = false
    try {
      await access(launcherPath)
      hasLauncherSource = true
    } catch {
      hasLauncherSource = false
    }

    // Probe CLI binary `--help` for `chariox <provider>` subcommand if CLI binary is available
    let cliSubcommandRecognized = null
    let cliProbeSnippet = null
    if (ctx.cliBinary) {
      try {
        const { stdout, stderr } = await execFileAsync(ctx.cliBinary, [fam, '--help'], { timeout: 10_000 })
        const out = `${stdout}\n${stderr}`
        cliSubcommandRecognized = !/unknown command|unrecognized subcommand/i.test(out) && out.trim().length > 0
        cliProbeSnippet = out.trim().slice(0, 160)
      } catch (err) {
        const out = `${err.stdout ?? ''}\n${err.stderr ?? ''}\n${err.message}`
        cliSubcommandRecognized = false
        cliProbeSnippet = out.trim().slice(0, 160)
      }
    }

    if (!hasLauncherSource) {
      return {
        status: 'FAIL',
        reason: `No native TUI launcher exists for ${fam} (missing apps/cli/src/native-tui/${fam}.ts; user-visible gap, not N/A)`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { hasLauncherSource, cliSubcommandRecognized, cliProbeSnippet },
      }
    }

    if (cliSubcommandRecognized === false) {
      return {
        status: 'FAIL',
        reason: `chariox ${fam} --help failed: ${cliProbeSnippet}`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { hasLauncherSource, cliSubcommandRecognized, cliProbeSnippet },
      }
    }

    return {
      status: 'N/A',
      reason: cliSubcommandRecognized === true
        ? `Native TUI launcher exists (${path.basename(launcherPath)}) and \`chariox ${fam} --help\` responded, but automated conformance drill does not run an interactive PTY or attach a second client`
        : `Native TUI launcher exists (${path.basename(launcherPath)}), but --cli-binary was omitted and automated conformance drill does not run an interactive PTY or attach a second client`,
      turnsUsed: 0,
      resolvedModel: ctx.model,
      evidence: { hasLauncherSource, cliSubcommandRecognized, cliProbeSnippet, livePtyVerified: false },
    }
  },

  /**
   * PC-31: Leased worker execution (remote machine)
   */
  async 'PC-31'(ctx) {
    const fam = providerFamily(ctx.provider)
    try {
      const catalogResp = unwrap(
        await ctx.client.send(requests.getProviderCatalogRequest({ force_refresh: false })),
        'ProviderCatalog',
      )
      const entry = (catalogResp.catalog?.all ?? []).find((p) => p.id === ctx.provider || p.id === fam)
      const remoteAliases = entry?.remote_machine_aliases ?? []

      if (ctx.remoteMachine) {
        const ws = await createTempWorkspace(ctx.tempRoot, 'pc31')
        let sessionId = null
        try {
          const session = unwrap(
            await ctx.client.send(requests.createSessionRequest(ws, ws, `pc31-leased-${fam}-${Date.now()}`)),
            'SessionCreated',
          ).session
          sessionId = session.id
          const att = unwrap(
            await ctx.client.send(requests.attachToSessionRequest(session.id, `pc31-client-${Date.now()}`)),
            'SessionAttached',
          ).attachment
          const spawned = unwrap(
            await ctx.client.send(requests.spawnAgentRequest(
              session.id,
              ctx.provider,
              `${fam}-leased`,
              ctx.model,
              ws,
              ctx.effort,
              'build',
              'yolo',
              ctx.remoteMachine,
              undefined,
              undefined,
              ctx.accountProfile,
            )),
            'AgentSpawned',
          ).agent
          const token = randomToken('LEASEDOK')
          const res = await submitPromptAndWait(
            ctx.client,
            session.id,
            att.id,
            spawned.id,
            `Reply with ONLY: ${token}`,
            { timeoutMs: ctx.timeoutMs },
          )
          const ok = res.text.includes(token)
          return {
            status: ok ? 'PASS' : 'FAIL',
            reason: ok
              ? `Leased worker turn on ${ctx.remoteMachine} completed and returned ${token}`
              : `Leased worker turn on ${ctx.remoteMachine} did not return ${token}`,
            turnsUsed: 1,
            resolvedModel: ctx.model,
            evidence: { remoteMachine: ctx.remoteMachine, ok, remoteAliases },
          }
        } finally {
          if (sessionId) await ctx.client.send(requests.endSessionRequest(sessionId)).catch(() => {})
          await rm(ws, { recursive: true, force: true }).catch(() => {})
        }
      }

      // Without an explicit disposable remote worker target, never report PASS without a live leased turn
      return {
        status: 'N/A',
        reason: remoteAliases.length > 0
          ? `Provider advertised on ${remoteAliases.length} enrolled remote worker machine(s): ${remoteAliases.join(', ')}, but --remote-machine was omitted so no live leased turn was executed`
          : `No remote worker machine advertised ${fam} on this kernel (pass --remote-machine with a disposable worker to execute live leased turn)`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { provider: ctx.provider, remoteAliases, liveLeasedTurnExecuted: false },
      }
    } catch (error) {
      return {
        status: 'FAIL',
        reason: `Leased worker check failed for ${fam}: ${error.message}`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: { error: error.message },
      }
    }
  },

  /**
   * PC-32: Local Docker slice execution & Workspace Live Sync
   */
  async 'PC-32'(ctx) {
    const fam = providerFamily(ctx.provider)
    if (!ctx.withSlice) {
      return {
        status: 'N/A',
        reason: `Live local Docker slice execution and managed Workspace Live Sync write-refusal checks require --with-slice (not verified in host-only drill for ${fam})`,
        turnsUsed: 0,
        resolvedModel: ctx.model,
        evidence: {
          provider: fam,
          withSlice: false,
        },
      }
    }
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc32')
    const kernel = await ctx.getDisposableKernel('pc32')
    const client = kernel.client
    let room = null
    try {
      // Probe slice provider auth only against a provisioned slice (check target client first, then disposable kernel)
      // so the request reaches provider validation.
      let sliceProbeClient = ctx.client ?? client
      let slicesResp = await sliceProbeClient.send(requests.listSlicesRequest()).catch(() => null)
      let slices = slicesResp?.SlicesListed?.slices ?? slicesResp?.Slices?.slices ?? []
      if (slices.length === 0 && sliceProbeClient !== client) {
        sliceProbeClient = client
        slicesResp = await sliceProbeClient.send(requests.listSlicesRequest()).catch(() => null)
        slices = slicesResp?.SlicesListed?.slices ?? slicesResp?.Slices?.slices ?? []
      }
      const existingSlice = slices[0] ?? null
      let sliceProbe = null
      let unsupportedSliceProvider = false
      let sliceAuthImported = false
      if (existingSlice?.id) {
        const probeAccount = sliceProbeClient === client ? kernel.accountProfile : ctx.accountProfile
        sliceProbe = await sliceProbeClient.send(
          requests.importSliceProviderAuthRequest(existingSlice.id, fam, probeAccount),
        ).catch((err) => ({ Error: String(err?.message ?? err) }))
        const probeText = JSON.stringify(sliceProbe)
        unsupportedSliceProvider = /unsupported slice provider/i.test(probeText)
        sliceAuthImported = Boolean(sliceProbe?.SliceProviderAuthImported)
      }

      const targetFile = path.join(ws, 'pc32-sync.txt')
      const syncToken = randomToken('PC32SYNC')
      room = await createRoomWithAgent(client, {
        workspace: ws,
        provider: ctx.provider,
        accountProfile: kernel.accountProfile,
        model: ctx.model,
        effort: ctx.effort,
        workspaceLiveSyncMode: 'tracked',
      })
      await submitPromptAndWait(
        client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Write the exact text ${syncToken} to ${targetFile} and reply DONE.`,
        { timeoutMs: ctx.timeoutMs },
      )
      const written = await readFile(targetFile, 'utf8').catch(() => '')
      const syncStatus = await client.send(requests.getWorkspaceLiveSyncStatusRequest(room.session.id)).catch(() => null)
      const trackedWriteOk = written.includes(syncToken)

      const issues = []
      if (unsupportedSliceProvider) {
        issues.push(`local Docker slice auth RPC rejected provider "${fam}" as unsupported`)
      }
      if (!trackedWriteOk) {
        issues.push(`Workspace Live Sync tracked turn did not write ${syncToken}`)
      }
      if (issues.length > 0) {
        return {
          status: 'FAIL',
          reason: issues.join('; '),
          turnsUsed: 1,
          resolvedModel: ctx.model,
          evidence: {
            unsupportedSliceProvider,
            trackedWriteOk,
            sliceProbe: truncateJson(sliceProbe, 180),
            syncStatusSnippet: truncateJson(syncStatus, 180),
          },
        }
      }

      return {
        status: 'N/A',
        reason: sliceAuthImported
          ? `Slice auth import succeeded for ${fam} on provisioned slice ${existingSlice.id} and tracked Workspace Live Sync write succeeded, but full Docker container turn + managed write refusal was not executed`
          : existingSlice?.id
            ? `Tracked Workspace Live Sync write succeeded, but slice auth import on ${existingSlice.id} did not succeed (${truncateJson(sliceProbe, 120)}) and no full Docker container turn was executed`
            : `Tracked Workspace Live Sync write succeeded, but no provisioned local Docker slice existed to probe slice provider auth or execute a slice turn for ${fam}`,
        turnsUsed: 1,
        resolvedModel: ctx.model,
        evidence: {
          unsupportedSliceProvider,
          trackedWriteOk,
          existingSliceId: existingSlice?.id ?? null,
          sliceAuthImported,
          sliceProbe: sliceProbe ? truncateJson(sliceProbe, 180) : null,
          syncStatusSnippet: truncateJson(syncStatus, 180),
        },
      }
    } finally {
      if (room) await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },

  /**
   * PC-33: Provider CLI updates (detect new version + person-driven per-machine Update all / each / Skip)
   */
  async 'PC-33'(ctx) {
    const fam = providerFamily(ctx.provider)
    const profilesResp = unwrap(
      await ctx.client.send(requests.listProviderAccountProfilesRequest(fam)),
      'ProviderAccountProfilesListed',
    )
    const prof = (profilesResp.profiles ?? []).find((p) => p.detected_provider_version)
    const detectedVersion = prof?.detected_provider_version ?? null

    // Probe kernel API for provider CLI update detection/offer fields on profile or health
    const healthResp = await ctx.client.send(requests.getDaemonHealthRequest()).catch(() => null)
    const hasUpdateCheckField = /available_provider_version|cli_update|provider_cli_update/i.test(
      JSON.stringify({ prof, healthResp }),
    )

    return {
      status: hasUpdateCheckField ? 'PASS' : 'FAIL',
      reason: hasUpdateCheckField
        ? `Kernel exposes provider CLI update status for ${fam} (current=${detectedVersion})`
        : `Kernel detects current CLI version (${detectedVersion ?? 'none'}) but has no provider CLI update detection or person-driven Update all / each / Skip offer for ${fam}`,
      turnsUsed: 0,
      resolvedModel: ctx.model,
      evidence: { detectedVersion, hasUpdateCheckField },
    }
  },

  /**
   * PC-34: Agent self-settings (agent settings set with no gate)
   */
  async 'PC-34'(ctx) {
    const ws = await createTempWorkspace(ctx.tempRoot, 'pc34')
    const room = await createRoomWithAgent(ctx.client, {
      workspace: ws,
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      effort: ctx.effort,
    })
    try {
      const targetEffort = ctx.altEffort ?? (ctx.effort === 'low' ? 'medium' : 'low')
      let cardsRaised = 0
      const res = await submitPromptAndWait(
        ctx.client,
        room.session.id,
        room.attachment.id,
        room.agent.id,
        `Call the Chariox tool \`chariox.room.run_command\` with command \`agent settings set --effort ${targetEffort} --reason "pc34 conformance check"\`. Then reply with ONLY the tool result status.`,
        {
          timeoutMs: ctx.timeoutMs,
          onPoll: ({ state }) => {
            cardsRaised += extractActiveInteractions(state).length
          },
        },
      )
      const finalState = await getSessionState(ctx.client, room.session.id)
      const finalAgent = getAgentRecord(finalState, room.agent.id)
      const effortChanged = finalAgent?.effort === targetEffort

      const issues = []
      if (cardsRaised > 0) issues.push(`agent self-settings raised ${cardsRaised} unexpected gate/approval card(s)`)
      if (!effortChanged) {
        issues.push(`agent effort did not change to "${targetEffort}" (current="${finalAgent?.effort ?? 'null'}", reply="${res.text.slice(0, 120)}")`)
      }

      return {
        status: issues.length === 0 ? 'PASS' : 'FAIL',
        reason: issues.length === 0
          ? `Agent changed its own effort (${ctx.effort} -> ${targetEffort}) via \`agent settings set\` with zero gate cards`
          : issues.join('; '),
        turnsUsed: 1,
        resolvedModel: finalAgent?.model ?? ctx.model,
        evidence: {
          initialEffort: ctx.effort,
          targetEffort,
          finalEffort: finalAgent?.effort ?? null,
          cardsRaised,
          replySnippet: res.text.slice(0, 180),
        },
      }
    } finally {
      await room.cleanup()
      await rm(ws, { recursive: true, force: true }).catch(() => {})
    }
  },
}
