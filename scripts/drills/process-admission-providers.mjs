import { resolve } from 'node:path'
import {
  PROVIDER_IDS,
  formatProviderChoices,
  isRegisteredProvider,
  providerDescriptor,
} from '../lib/provider-registry.mjs'

function requireFlag(flags, key) {
  const value = flags.get(key)
  if (typeof value !== 'string' || !value.trim()) {
    throw new Error(`${key} is required`)
  }
  return value
}

export function planProcessAdmissionProviders(flags) {
  const agentCount = Number(flags.get('--agents') ?? 1)
  const defaultProvider = flags.get('--default-provider') ?? 'claude'
  if (!isRegisteredProvider(defaultProvider)) {
    throw new Error(`--default-provider must be one of ${formatProviderChoices()}`)
  }

  const assignedProvider = new Map()
  const activeProviders = new Set()

  for (const providerId of PROVIDER_IDS) {
    const numbers = (flags.get(`--${providerId}-agents`) ?? '')
      .split(',')
      .filter(Boolean)
      .map(Number)
    if (!numbers.length) continue
    activeProviders.add(providerId)
    for (const n of numbers) assignedProvider.set(n, providerId)
  }

  for (let n = 1; n <= agentCount; n++) {
    if (!assignedProvider.has(n)) {
      activeProviders.add(defaultProvider)
      break
    }
  }

  const providerSpecs = new Map()
  for (const providerId of activeProviders) {
    const descriptor = providerDescriptor(providerId)
    const thirdPartyHost = Boolean(descriptor?.hosts_third_party_models)
    const profileDirFlag = flags.get(`--${providerId}-profile-dir`)
    let enrollment
    if (providerId === 'claude' && !profileDirFlag) {
      enrollment = {
        mode: 'login_file',
        loginFile: resolve(requireFlag(flags, '--login-file')),
      }
    } else {
      enrollment = {
        mode: 'link_profile',
        profileDir: resolve(requireFlag(flags, `--${providerId}-profile-dir`)),
        thirdPartyHost,
      }
    }

    let model = flags.get(`--${providerId}-model`) ?? null
    if (!model) {
      if (providerId === 'claude') model = 'claude-haiku-5-5'
      else if (thirdPartyHost) model = 'opencode-go/deepseek-v4.1-flash'
      else if (providerId === 'codex') model = 'gpt-6-luna'
      else throw new Error(`--${providerId}-model is required for provider ${providerId}`)
    }

    const explicitEffort = flags.get(`--${providerId}-effort`)
    const effort = explicitEffort ?? (providerId !== 'claude' && !thirdPartyHost ? 'low' : null)

    providerSpecs.set(providerId, {
      providerId,
      model,
      effort,
      thirdPartyHost,
      enrollment,
    })
  }

  return {
    agentCount,
    defaultProvider,
    assignedProvider,
    providerSpecs,
  }
}

export async function initializeProcessAdmissionProviders(
  plan,
  { rpc, readLoginToken, note = () => {} },
) {
  const profiles = new Map()
  for (const [providerId, spec] of plan.providerSpecs) {
    if (spec.enrollment.mode === 'login_file') {
      const accountProfile = (await rpc({
        SetProviderAccountCredential: {
          provider: providerId,
          account_profile: 'default',
          value: readLoginToken(spec.enrollment.loginFile),
          overwrite: true,
        },
      })).ProviderAccountCredentialStored.account_profile
      profiles.set(providerId, accountProfile)
      note('login-stored', { provider: providerId })
      continue
    }

    const label = `drill-${providerId}`
    const linked = (await rpc({
      LinkProviderAccountProfile: {
        provider: providerId,
        label,
        path: spec.enrollment.profileDir,
      },
    })).ProviderAccountProfile.profile
    if (spec.enrollment.thirdPartyHost) {
      await rpc({
        RefreshProviderAccountProfile: {
          provider: providerId,
          account_profile: linked.profile_id,
        },
      })
      const listed = (await rpc({
        ListProviderAccountProfiles: { provider: providerId },
      })).ProviderAccountProfilesListed.profiles.find((profile) => profile.label === label)
      profiles.set(providerId, listed?.profile_id ?? linked.profile_id)
      note(`${providerId}-linked`, { profile: linked.profile_id })
    } else {
      profiles.set(providerId, label)
      note(`${providerId}-linked`)
    }
  }
  return profiles
}

export function buildProcessAdmissionSpawnChoice(plan, profiles, agentNumber) {
  const provider = plan.assignedProvider.get(agentNumber) ?? plan.defaultProvider
  const spec = plan.providerSpecs.get(provider)
  if (!spec) throw new Error(`missing provider spec for ${provider}`)
  const accountProfile = profiles.get(provider)
  if (!accountProfile) throw new Error(`missing initialized account profile for ${provider}`)
  return {
    provider,
    choice: {
      account_profile: accountProfile,
      model: spec.model,
      ...(spec.effort ? { effort: spec.effort } : {}),
    },
  }
}
