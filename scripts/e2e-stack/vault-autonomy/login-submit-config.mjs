import { readFile, readdir } from 'node:fs/promises'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import {
  formatProviderChoices,
  isRegisteredProvider,
  providerDescriptor,
} from '../../lib/provider-registry.mjs'

function envPrefix(provider) {
  return provider.toUpperCase().replace(/[^A-Z0-9]+/g, '_')
}

export function resolveLoginSubmitProviderConfig(env) {
  const provider = env.LSUB_PROVIDER ?? 'codex'
  if (!isRegisteredProvider(provider)) {
    throw new Error(`LSUB_PROVIDER must be one of ${formatProviderChoices()}`)
  }
  const descriptor = providerDescriptor(provider)
  const binEnvKey = `CHARIOX_${envPrefix(provider)}_BIN`
  const explicitBin = env.LSUB_PROVIDER_BIN ?? env[binEnvKey]
  const usesSetupToken = provider === 'claude' && !env.LSUB_PROFILE_HOME

  let enrollment
  if (usesSetupToken) {
    const tokenFile = env.LSUB_CLAUDE_TOKEN_FILE
    if (!tokenFile || !path.isAbsolute(tokenFile)) {
      throw new Error('Set LSUB_CLAUDE_TOKEN_FILE to an absolute token file path for claude (or set LSUB_PROFILE_HOME)')
    }
    enrollment = { mode: 'setup_token', provider, tokenFile }
  } else {
    const profilePath = env.LSUB_PROFILE_HOME
    if (!profilePath || !path.isAbsolute(profilePath)) {
      throw new Error(`Set LSUB_PROFILE_HOME to an absolute profile directory for ${provider}`)
    }
    enrollment = { mode: 'link_profile', provider, profilePath }
  }

  let model = env.LSUB_MODEL ?? null
  if (!model) {
    if (provider === 'claude') model = 'claude-haiku-5-5'
    else if (provider === 'codex') model = 'gpt-6-luna'
    else if (descriptor?.hosts_third_party_models) model = 'opencode-go/deepseek-v4.1-flash'
    else throw new Error(`Set LSUB_MODEL for provider ${provider}`)
  }

  const executable = explicitBin
    ?? (provider === 'claude'
      ? '/root/.local/bin/claude'
      : provider === 'codex'
        ? '/usr/local/bin/codex'
        : provider)

  const kernelEnvironment = {
    ...(provider === 'claude' ? { IS_SANDBOX: '1' } : {}),
    ...(explicitBin ? { [binEnvKey]: explicitBin } : {}),
  }

  return {
    provider,
    model,
    executable,
    enrollment,
    kernelEnvironment,
  }
}

export async function enrollLoginSubmitProvider(
  fixture,
  config,
  { readTokenFile, privateValues = [], check = () => {} },
) {
  const { enrollment } = config
  if (enrollment.mode === 'setup_token') {
    const token = readTokenFile(enrollment.tokenFile).trim()
    privateValues.push(token)
    const profile = (await fixture.send({
      CreateProviderAccountProfile: { provider: enrollment.provider, label: 'vpaste drill' },
    })).ProviderAccountProfile.profile
    const afterVaultUnlock = async () => {
      await fixture.send({
        SetProviderAccountCredential: {
          session_id: null,
          agent_id: null,
          provider: enrollment.provider,
          account_profile: profile.profile_id,
          value: token,
          run: false,
          overwrite: false,
        },
      })
      const verified = (await fixture.send({
        RefreshProviderAccountProfile: {
          provider: enrollment.provider,
          account_profile: profile.profile_id,
        },
      })).ProviderAccountProfile.profile
      check(`${enrollment.provider} drill profile authenticated`, verified.auth_state !== 'Unauthorized')
    }
    return { profile, afterVaultUnlock }
  }

  const profile = (await fixture.send({
    LinkProviderAccountProfile: {
      provider: enrollment.provider,
      label: 'vpaste drill',
      path: enrollment.profilePath,
    },
  })).ProviderAccountProfile.profile
  const verified = (await fixture.send({
    RefreshProviderAccountProfile: {
      provider: enrollment.provider,
      account_profile: profile.profile_id,
    },
  })).ProviderAccountProfile.profile
  check(`${enrollment.provider} drill profile authenticated`, verified.auth_state !== 'Unauthorized')
  return { profile, afterVaultUnlock: null }
}

function collectTranscriptBlocks(entry, out) {
  if (!entry || typeof entry !== 'object') return
  if (Array.isArray(entry)) {
    for (const item of entry) collectTranscriptBlocks(item, out)
    return
  }
  const payload = entry.payload ?? entry.message ?? entry
  if (payload && typeof payload === 'object') {
    out.push(payload)
    if (Array.isArray(payload.content)) {
      for (const item of payload.content) out.push(item)
    }
    if (Array.isArray(payload.parts)) {
      for (const item of payload.parts) out.push(item)
    }
    if (Array.isArray(payload.info?.parts)) {
      for (const item of payload.info.parts) out.push(item)
    }
  }
  for (const key of ['messages', 'conversation', 'entries', 'parts']) {
    if (Array.isArray(entry[key])) {
      for (const item of entry[key]) collectTranscriptBlocks(item, out)
    }
  }
}

function formatToolOutput(raw, safe) {
  if (raw == null) return null
  const text = typeof raw === 'string' ? raw : JSON.stringify(raw)
  return safe(text).slice(0, 600)
}

export function extractTranscriptPastes(entries, { safe = String } = {}) {
  const calls = new Map()
  const scripts = new Map()
  const blocks = []
  for (const entry of entries) collectTranscriptBlocks(entry, blocks)

  let anonymousIndex = 0
  for (const block of blocks) {
    if (!block || typeof block !== 'object') continue
    if (block.type === 'tool') {
      const toolName = String(block.tool ?? block.name ?? '')
      if (!/kernel_browser_paste_secret/.test(toolName)) continue
      const id = String(block.callID ?? block.call_id ?? block.id ?? block.partID ?? block.partId ?? `tool-${++anonymousIndex}`)
      const state = block.state && typeof block.state === 'object' ? block.state : {}
      const rawOutput = state.output ?? state.metadata?.output ?? state.metadata?.stdout ?? block.output ?? state.raw ?? null
      const errorText = state.error ?? (state.status === 'error' ? (rawOutput ?? 'tool call error') : null)
      const output = errorText != null
        ? formatToolOutput({ isError: true, error: errorText, ...(rawOutput != null ? { output: rawOutput } : {}) }, safe)
        : formatToolOutput(rawOutput, safe)
      calls.set(id, { id, output })
      continue
    }

    const id = block.call_id ?? block.id ?? block.tool_use_id
    if (!id) continue
    if (['function_call', 'tool_use'].includes(block.type) && /kernel_browser_paste_secret/.test(block.name ?? '')) {
      calls.set(id, { id, output: null })
    }
    if (block.type === 'custom_tool_call') {
      const count = (String(block.input ?? '').match(/kernel_browser_paste_secret\(/g) ?? []).length
      if (count) scripts.set(id, count)
    }
    if (['function_call_output', 'tool_result'].includes(block.type) && calls.has(id)) {
      calls.get(id).output = formatToolOutput(block.output ?? block.content, safe)
    }
    if (block.type === 'custom_tool_call_output' && scripts.has(id)) {
      for (let index = 0; index < scripts.get(id); index++) {
        calls.set(`${id}#${index}`, { id, output: formatToolOutput(block.output, safe) })
      }
    }
  }
  return [...calls.values()]
}

async function readSqliteHistory(dbPath, marker) {
  const entries = []
  const matchedSources = []
  const rawBuffers = []
  const db = new DatabaseSync(dbPath, { readOnly: true })
  try {
    const tables = new Set(
      db.prepare("select name from sqlite_master where type = 'table'").all().map((row) => row.name),
    )
    if (!tables.has('session') || !tables.has('message') || !tables.has('part')) {
      return { entries, matchedSources, rawBuffers }
    }
    const sessions = db.prepare(
      `select distinct s.id
         from session s
         left join message m on m.session_id = s.id
         left join part p on p.message_id = m.id
        where instr(coalesce(s.title, ''), ?) > 0
           or instr(coalesce(m.data, ''), ?) > 0
           or instr(coalesce(p.data, ''), ?) > 0`,
    ).all(marker, marker, marker)
    if (!sessions.length) return { entries, matchedSources, rawBuffers }

    const partStmt = db.prepare(
      `select p.id, p.message_id, p.data
         from part p
         join message m on m.id = p.message_id
        where m.session_id = ?
        order by p.time_created asc, p.id asc`,
    )
    const msgStmt = db.prepare(
      `select m.id, m.data
         from message m
        where m.session_id = ?
        order by m.time_created asc, m.id asc`,
    )
    const textChunks = []
    for (const { id: sessionId } of sessions) {
      matchedSources.push(`${dbPath}#${sessionId}`)
      for (const row of msgStmt.all(sessionId)) {
        if (typeof row.data === 'string') {
          textChunks.push(row.data)
          try { entries.push(JSON.parse(row.data)) } catch { /* ignore non-JSON row */ }
        }
      }
      for (const row of partStmt.all(sessionId)) {
        if (typeof row.data === 'string') {
          textChunks.push(row.data)
          try {
            const parsed = JSON.parse(row.data)
            if (parsed && typeof parsed === 'object' && !parsed.id && row.id) parsed.id = row.id
            entries.push(parsed)
          } catch { /* ignore non-JSON part */ }
        }
      }
    }
    rawBuffers.push(Buffer.from(textChunks.join('\n'), 'utf8'))
    for (const candidate of [dbPath, `${dbPath}-wal`, `${dbPath}-shm`]) {
      const bytes = await readFile(candidate).catch(() => null)
      if (bytes) rawBuffers.push(bytes)
    }
  } finally {
    db.close()
  }
  return { entries, matchedSources, rawBuffers }
}

export function loginSubmitTranscriptRoot(config, scratchDir) {
  if (config.provider === 'codex') return path.join(config.enrollment.profilePath, 'sessions')
  if (config.enrollment.mode === 'link_profile') return config.enrollment.profilePath
  return path.join(scratchDir, 'home', 'state', 'provider-accounts', 'local', config.provider)
}

export async function readLoginSubmitNativeHistory(
  config,
  { scratchDir, marker, safe = String },
) {
  const transcriptRoot = loginSubmitTranscriptRoot(config, scratchDir)
  const roots = [transcriptRoot]
  if (scratchDir) {
    const providerAccountRoot = path.join(scratchDir, 'home', 'state', 'provider-accounts', 'local', config.provider)
    const xdgDataRoot = path.join(scratchDir, 'home', 'data', config.provider)
    for (const extra of [providerAccountRoot, xdgDataRoot]) {
      if (!roots.includes(extra)) roots.push(extra)
    }
  }
  const seenFiles = new Set()
  const jsonlFiles = []
  const jsonFiles = []
  const sqliteFiles = []
  const walk = async (directory) => {
    for (const item of await readdir(directory, { withFileTypes: true }).catch(() => [])) {
      const filename = path.join(directory, item.name)
      if (item.isDirectory()) {
        await walk(filename)
        continue
      }
      const key = path.resolve(filename)
      if (seenFiles.has(key)) continue
      seenFiles.add(key)
      if (item.name.endsWith('.jsonl')) jsonlFiles.push(filename)
      else if (item.name.endsWith('.json')) jsonFiles.push(filename)
      else if (item.name === 'opencode.db') sqliteFiles.push(filename)
    }
  }
  for (const root of roots) await walk(root)

  const matchedSources = []
  const rawBuffers = []
  const entries = []

  for (const filename of jsonlFiles) {
    const bytes = await readFile(filename)
    const text = bytes.toString('utf8')
    if (!text.includes(marker)) continue
    matchedSources.push(filename)
    rawBuffers.push(bytes)
    for (const line of text.split('\n').filter(Boolean)) {
      try { entries.push(JSON.parse(line)) } catch { /* ignore malformed line */ }
    }
  }

  for (const filename of jsonFiles) {
    const bytes = await readFile(filename)
    const text = bytes.toString('utf8')
    if (!text.includes(marker)) continue
    let parsed
    try { parsed = JSON.parse(text) } catch { continue }
    matchedSources.push(filename)
    rawBuffers.push(bytes)
    entries.push(parsed)
  }

  for (const dbPath of sqliteFiles) {
    const sqlite = await readSqliteHistory(dbPath, marker)
    matchedSources.push(...sqlite.matchedSources)
    rawBuffers.push(...sqlite.rawBuffers)
    entries.push(...sqlite.entries)
  }

  return {
    transcriptRoot,
    matchedSources,
    rawBuffers,
    calls: extractTranscriptPastes(entries, { safe }),
  }
}
