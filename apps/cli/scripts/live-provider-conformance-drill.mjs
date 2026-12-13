#!/usr/bin/env node
/**
 * Reusable Live Provider Conformance Suite (PC-01 .. PC-34)
 *
 * Runs the same live conformance cells against any Chariox provider by name
 * on a real kernel with a real agent of that provider. Each cell prints
 * PASS / FAIL / N/A with a mandatory one-line reason and structured evidence.
 *
 * Spec: docs/PROVIDER_CONFORMANCE.md
 */
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { CORE_CELLS } from './lib/provider-conformance-cells-core.mjs'
import { EXTENDED_CELLS } from './lib/provider-conformance-cells-extended.mjs'
import {
  DEFAULT_TIMEOUT_MS,
  LocalIpcClient,
  linkProfilesOnKernel,
  providerFamily,
  repoRoot,
  requests,
  resolveDisposableAccountProfile,
  resolveKernelBinary,
  startDrillKernel,
  unwrap,
} from './lib/provider-conformance-harness.mjs'

const ALL_CELLS = { ...CORE_CELLS, ...EXTENDED_CELLS }
const ORDERED_CELL_IDS = Object.keys(ALL_CELLS).sort((a, b) => {
  const na = Number(a.replace('PC-', ''))
  const nb = Number(b.replace('PC-', ''))
  return na - nb
})

function parseArgs(argv) {
  const opts = {
    provider: null,
    account: null,
    model: null,
    altModel: null,
    effort: null,
    altEffort: null,
    cells: 'all',
    spawnKernel: false,
    kernel: process.env.CHARIOX_KERNEL_URL ?? null,
    drillKernelBinary: process.env.CHARIOX_KERNEL_BINARY ?? null,
    cliBinary: process.env.CHARIOX_CLI ?? null,
    linkProfiles: {},
    importNative: false,
    claudeTokenFile: null,
    switchPeerProvider: null,
    switchPeerAccount: null,
    switchPeerModel: null,
    switchPeerEffort: null,
    remoteMachine: null,
    withSlice: false,
    timeoutMs: DEFAULT_TIMEOUT_MS,
    tempDir: null,
    jsonOut: null,
    keepTemp: false,
    help: false,
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--provider') opts.provider = argv[++i]
    else if (arg === '--account') opts.account = argv[++i]
    else if (arg === '--model') opts.model = argv[++i]
    else if (arg === '--alt-model') opts.altModel = argv[++i]
    else if (arg === '--effort') opts.effort = argv[++i]
    else if (arg === '--alt-effort') opts.altEffort = argv[++i]
    else if (arg === '--cells') opts.cells = argv[++i]
    else if (arg === '--spawn-kernel') {
      opts.spawnKernel = true
      opts.kernel = null
      delete process.env.CHARIOX_AGENT_CLI_TOKEN
      delete process.env.CHARIOX_KERNEL_URL
    }
    else if (arg === '--kernel') opts.kernel = argv[++i]
    else if (arg === '--drill-kernel-binary') opts.drillKernelBinary = argv[++i]
    else if (arg === '--cli-binary') opts.cliBinary = argv[++i]
    else if (arg === '--link-profile') {
      const raw = argv[++i] ?? ''
      const eq = raw.indexOf('=')
      if (eq <= 0) throw new Error(`invalid --link-profile "${raw}"; expected <provider>=<path>`)
      opts.linkProfiles[raw.slice(0, eq)] = raw.slice(eq + 1)
    } else if (arg === '--import-native') opts.importNative = true
    else if (arg === '--claude-token-file') opts.claudeTokenFile = argv[++i]
    else if (arg === '--switch-peer-provider') opts.switchPeerProvider = argv[++i]
    else if (arg === '--switch-peer-account') opts.switchPeerAccount = argv[++i]
    else if (arg === '--switch-peer-model') opts.switchPeerModel = argv[++i]
    else if (arg === '--switch-peer-effort') opts.switchPeerEffort = argv[++i]
    else if (arg === '--remote-machine') opts.remoteMachine = argv[++i]
    else if (arg === '--with-slice') opts.withSlice = true
    else if (arg === '--timeout-ms') opts.timeoutMs = Number(argv[++i])
    else if (arg === '--temp-dir') opts.tempDir = argv[++i]
    else if (arg === '--json-out') opts.jsonOut = argv[++i]
    else if (arg === '--keep-temp') opts.keepTemp = true
    else if (arg === '--help' || arg === '-h') opts.help = true
    else throw new Error(`unknown argument: ${arg}`)
  }
  return opts
}

function printHelp() {
  console.log([
    'Usage: node apps/cli/scripts/live-provider-conformance-drill.mjs --provider <name> [options]',
    '',
    'Runs the Chariox Provider Conformance Suite (PC-01..PC-34) against a real kernel and provider.',
    'Each cell prints PASS / FAIL / N/A with a mandatory one-line reason and evidence.',
    '',
    'Options:',
    '  --provider <name>               Provider id (codex, claude-p, claude-headless, opencode, antigravity, ...)',
    '  --account <profile-id>          Authenticated account profile id on target kernel (auto-selected if omitted)',
    '  --model <model-id>              Primary validation model (auto-selected if omitted)',
    '  --alt-model <model-id>          Alternate model for switch cells (PC-23, PC-28)',
    '  --effort <level>                Primary reasoning/thinking effort',
    '  --alt-effort <level>            Alternate effort for switch/self-settings cells (PC-28, PC-34)',
    '  --cells all|PC-01,PC-02,...     Subset of cells to run (default: all)',
    '  --spawn-kernel                  Always spawn an isolated disposable drill kernel (ignores CHARIOX_KERNEL_URL)',
    '  --kernel <ws://...>             Existing kernel URL (defaults to CHARIOX_KERNEL_URL; never restarted)',
    '  --drill-kernel-binary <path>    chariox-kernel binary for isolated/restart/hot-reload cells',
    '  --cli-binary <path>             chariox CLI binary for PC-30 native TUI probe',
    '  --link-profile <prov>=<dir>     Product-linked profile directory for disposable drill kernels (repeatable)',
    '  --claude-token-file <path>      Optional Claude setup-token file for disposable drill kernels (never printed)',
    '  --switch-peer-provider <prov>   Peer provider for PC-23 cross-provider context switch',
    '  --switch-peer-account <id>      Peer account profile id for PC-23',
    '  --switch-peer-model <id>        Peer model id for PC-23',
    '  --switch-peer-effort <level>    Peer effort for PC-23',
    '  --remote-machine <alias>        Optional remote worker machine alias for PC-31 live leased turn',
    '  --with-slice                    Enable live local Docker slice execution checks for PC-32',
    `  --timeout-ms <ms>               Per-turn timeout (default: ${DEFAULT_TIMEOUT_MS})`,
    '  --temp-dir <dir>                Base directory for disposable drill workspaces/kernels (avoid /tmp tmpfs)',
    '  --json-out <path>               Write full JSON report with per-cell evidence to this path',
    '  --keep-temp                     Keep temp workspaces on exit',
  ].join('\n'))
}

function selectCells(spec) {
  if (!spec || spec === 'all') return ORDERED_CELL_IDS
  const requested = spec.split(',').map((s) => s.trim().toUpperCase()).filter(Boolean)
  for (const id of requested) {
    if (!ALL_CELLS[id]) {
      throw new Error(`unknown cell "${id}"; valid cells: ${ORDERED_CELL_IDS.join(', ')}`)
    }
  }
  return requested
}

async function resolveAccountProfile(client, fam, explicit = null) {
  if (explicit) return explicit
  const profilesResp = unwrap(
    await client.send(requests.listProviderAccountProfilesRequest(fam)),
    'ProviderAccountProfilesListed',
  )
  const profiles = profilesResp.profiles ?? []
  // Prefer an authenticated profile with non-exhausted usage if available
  const authProfiles = profiles.filter((p) => p.auth_state === 'authenticated')
  const healthy = authProfiles.find((p) => {
    const meters = p.usage?.meters ?? []
    return !meters.some((m) => m.kind === 'rolling_limit' && m.state === 'exhausted')
  })
  return (healthy ?? authProfiles[0] ?? profiles.find((p) => p.is_default) ?? profiles[0])?.profile_id ?? 'default'
}

async function resolveDefaults(client, opts) {
  const fam = providerFamily(opts.provider)
  const accountProfile = await resolveAccountProfile(client, fam, opts.account)

  const catalogResp = unwrap(
    await client.send(requests.getProviderCatalogRequest({ force_refresh: false })),
    'ProviderCatalog',
  )
  const catalog = catalogResp.catalog ?? {}
  const entry = (catalog.all ?? []).find((p) => p.id === opts.provider)
    ?? (catalog.all ?? []).find((p) => p.id === fam)
  const modelsMap = entry?.models ?? {}
  const modelIds = Object.keys(modelsMap)

  let model = opts.model
  if (!model) {
    if (fam === 'codex') model = modelIds.includes('gpt-6-luna') ? 'gpt-6-luna' : modelIds[0]
    else if (fam === 'claude') model = modelIds.includes('claude-haiku-5-5') ? 'claude-haiku-5-5' : modelIds[0]
    else if (fam === 'opencode') model = 'opencode-go/deepseek-v4.1-flash'
    else if (fam === 'antigravity') model = modelIds.includes('gemini-4-carbon') ? 'gemini-4-carbon' : (modelIds.includes('gemini-4-neon') ? 'gemini-4-neon' : modelIds[0])
    else model = catalog.default?.[opts.provider] ?? modelIds[0]
  }
  const chosenModelObj = modelsMap[model] ?? null
  const variants = chosenModelObj?.variants ? Object.keys(chosenModelObj.variants) : []
  const effort = opts.effort ?? (variants.includes('low') ? 'low' : (variants[0] ?? null))
  const altEffort = opts.altEffort ?? variants.find((v) => v !== effort) ?? (effort === 'low' ? 'medium' : 'low')
  const altModel = opts.altModel ?? modelIds.find((id) => id !== model && !/orchestrator/i.test(id)) ?? model

  return { accountProfile, model, altModel, effort, altEffort }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2))
  if (opts.help || !opts.provider) {
    printHelp()
    process.exitCode = opts.help ? 0 : 1
    return
  }

  const cellIds = selectCells(opts.cells)
  const baseTemp = opts.tempDir ?? os.tmpdir()
  await mkdir(baseTemp, { recursive: true })
  const tempRoot = await mkdtemp(path.join(baseTemp, `chariox-provparity-${opts.provider}-`))
  const drillKernelBinary = await resolveKernelBinary(opts.drillKernelBinary).catch(() => null)

  let primaryClient = null
  let ownedPrimaryKernel = null
  const disposableKernels = []

  const usesExistingPrimaryKernel = Boolean(opts.kernel && !opts.spawnKernel)

  try {
    if (usesExistingPrimaryKernel) {
      primaryClient = new LocalIpcClient(opts.kernel, { localAuthEnvironment: process.env })
    } else {
      if (!drillKernelBinary) {
        throw new Error('neither --kernel nor --drill-kernel-binary / built chariox-kernel available')
      }
      const root = path.join(tempRoot, 'primary-kernel')
      ownedPrimaryKernel = await startDrillKernel({
        kernelBinary: drillKernelBinary,
        tempRoot: root,
        charioxHome: path.join(root, 'chariox-home'),
        workspace: path.join(root, 'workspace'),
      })
      const fam = providerFamily(opts.provider)
      const linked = await linkProfilesOnKernel(ownedPrimaryKernel.client, opts.linkProfiles, opts.claudeTokenFile)
      let importedProfileId = null
      if (opts.importNative) {
        const imported = await ownedPrimaryKernel.client.send(requests.importNativeProviderAccountProfileRequest(fam))
        const pid = imported?.ProviderAccountProfile?.profile?.profile_id
        if (pid) {
          importedProfileId = pid
          await ownedPrimaryKernel.client.send(requests.refreshProviderAccountProfileRequest(fam, pid))
          await ownedPrimaryKernel.client.send(requests.setDefaultProviderAccountProfileRequest(fam, pid))
        }
      }
      ownedPrimaryKernel.accountProfile = await resolveDisposableAccountProfile(
        ownedPrimaryKernel.client,
        fam,
        {
          linked,
          importedProfileId,
          explicitAccount: opts.account,
          usesExistingPrimaryKernel: false,
        },
      )
      primaryClient = ownedPrimaryKernel.client
    }

    const defaults = await resolveDefaults(primaryClient, {
      ...opts,
      account: usesExistingPrimaryKernel ? opts.account : ownedPrimaryKernel?.accountProfile ?? opts.account,
    })
    const fam = providerFamily(opts.provider)

    // Lazy disposable drill kernel factory (reused per unique extraEnv signature, never restarts shared kernel)
    let sharedDisposable = ownedPrimaryKernel
    async function getDisposableKernel(tag, extraEnv = {}) {
      if (!drillKernelBinary) {
        throw new Error(`cell ${tag} requires a disposable drill kernel; pass --drill-kernel-binary`)
      }
      const hasCustomEnv = Object.keys(extraEnv).length > 0
      if (!hasCustomEnv && sharedDisposable) return sharedDisposable
      const root = path.join(tempRoot, `drill-${tag}-${Date.now()}`)
      const k = await startDrillKernel({
        kernelBinary: drillKernelBinary,
        tempRoot: root,
        charioxHome: path.join(root, 'chariox-home'),
        workspace: path.join(root, 'workspace'),
        extraEnv,
      })
      const linked = await linkProfilesOnKernel(k.client, opts.linkProfiles, opts.claudeTokenFile)
      let importedProfileId = null
      if (opts.importNative) {
        const imported = await k.client.send(requests.importNativeProviderAccountProfileRequest(fam))
        const pid = imported?.ProviderAccountProfile?.profile?.profile_id
        if (pid) {
          importedProfileId = pid
          await k.client.send(requests.refreshProviderAccountProfileRequest(fam, pid))
          await k.client.send(requests.setDefaultProviderAccountProfileRequest(fam, pid))
        }
      }
      k.accountProfile = await resolveDisposableAccountProfile(k.client, fam, {
        linked,
        importedProfileId,
        explicitAccount: opts.account,
        usesExistingPrimaryKernel,
      })
      disposableKernels.push(k)
      if (!hasCustomEnv) sharedDisposable = k
      return k
    }

    const ctx = {
      provider: opts.provider,
      accountProfile: defaults.accountProfile,
      model: defaults.model,
      altModel: defaults.altModel,
      effort: defaults.effort,
      altEffort: defaults.altEffort,
      client: primaryClient,
      drillKernelBinary,
      cliBinary: opts.cliBinary,
      linkProfiles: opts.linkProfiles,
      claudeTokenFile: opts.claudeTokenFile,
      switchPeerProvider: opts.switchPeerProvider,
      switchPeerAccount: opts.switchPeerAccount,
      switchPeerModel: opts.switchPeerModel,
      switchPeerEffort: opts.switchPeerEffort,
      remoteMachine: opts.remoteMachine,
      withSlice: opts.withSlice,
      timeoutMs: opts.timeoutMs,
      tempRoot,
      repoRoot,
      getDisposableKernel,
    }

    console.log(`[provider-conformance] provider=${ctx.provider} account=${ctx.accountProfile} model=${ctx.model} effort=${ctx.effort ?? 'none'} cells=${cellIds.length}`)
    const results = []
    let totalTurns = 0

    for (const id of cellIds) {
      const startedAt = Date.now()
      let outcome
      try {
        outcome = await ALL_CELLS[id](ctx)
      } catch (error) {
        outcome = {
          status: 'FAIL',
          reason: `Unhandled cell error: ${error?.message ?? String(error)}`,
          turnsUsed: 0,
          resolvedModel: ctx.model,
          evidence: { error: error?.message ?? String(error) },
        }
      }
      const durationMs = Date.now() - startedAt
      totalTurns += outcome.turnsUsed ?? 0
      const record = {
        id,
        provider: ctx.provider,
        status: outcome.status,
        reason: outcome.reason,
        turnsUsed: outcome.turnsUsed ?? 0,
        resolvedModel: outcome.resolvedModel ?? ctx.model,
        durationMs,
        evidence: outcome.evidence ?? {},
      }
      results.push(record)
      console.log(`[${record.status.padEnd(4)}] ${id} (${(durationMs / 1000).toFixed(1)}s, turns=${record.turnsUsed}): ${record.reason}`)
    }

    const counts = { PASS: 0, FAIL: 0, 'N/A': 0 }
    for (const r of results) counts[r.status] = (counts[r.status] ?? 0) + 1
    const summary = {
      timestamp: new Date().toISOString(),
      provider: ctx.provider,
      accountProfile: ctx.accountProfile,
      model: ctx.model,
      altModel: ctx.altModel,
      effort: ctx.effort,
      altEffort: ctx.altEffort,
      totalTurns,
      counts,
      results,
    }

    console.log('\n=== CONFORMANCE SUMMARY ===')
    console.log(`Provider: ${ctx.provider} | Model: ${ctx.model} | Effort: ${ctx.effort ?? 'none'} | Turns: ${totalTurns}`)
    console.log(`PASS: ${counts.PASS} | FAIL: ${counts.FAIL} | N/A: ${counts['N/A']}`)

    if (opts.jsonOut) {
      await mkdir(path.dirname(path.resolve(opts.jsonOut)), { recursive: true })
      await writeFile(opts.jsonOut, JSON.stringify(summary, null, 2) + '\n', 'utf8')
      console.log(`Report written: ${opts.jsonOut}`)
    }

    if (counts.FAIL > 0) process.exitCode = 1
  } finally {
    for (const k of disposableKernels) {
      await k.stop().catch(() => {})
    }
    if (ownedPrimaryKernel) {
      await ownedPrimaryKernel.stop().catch(() => {})
    } else if (primaryClient) {
      await primaryClient.close?.().catch(() => {})
    }
    if (!opts.keepTemp) {
      await rm(tempRoot, { recursive: true, force: true }).catch(() => {})
    }
  }
}

main().catch((err) => {
  console.error('[provider-conformance] fatal:', err?.message ?? err)
  process.exitCode = 1
})
