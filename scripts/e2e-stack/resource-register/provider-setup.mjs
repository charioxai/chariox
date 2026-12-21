import path from 'node:path'
import {
  formatBackendChoices,
  isRegisteredProviderOrBackend,
  providerDescriptor,
  providerFamilyForLaunchId,
} from '../../lib/provider-registry.mjs'

export function resolveResourceRegisterProviders(options) {
  const providers = (options.get('--providers') ?? 'codex,claude-p')
    .split(',')
    .map((entry) => entry.trim())
    .filter(Boolean)
  if (!providers.length || providers.some((provider) => !isRegisteredProviderOrBackend(provider))) {
    throw new Error(`validation providers must be registered backends (${formatBackendChoices()})`)
  }

  return providers.map((provider) => {
    const family = providerFamilyForLaunchId(provider)
    const descriptor = providerDescriptor(family)
    const scopeRaw = options.get(`--${provider}-scope`) ?? options.get(`--${family}-scope`) ?? null
    const scopePath = scopeRaw ? path.resolve(scopeRaw) : null

    let enrollment
    if (family === 'claude' && !scopePath) {
      enrollment = { mode: 'setup_token', family }
    } else {
      if (!scopePath) {
        throw new Error(`set --${family}-scope for ${provider}`)
      }
      enrollment = { mode: 'link_profile', family, scopePath }
    }

    let model = options.get(`--${provider}-model`) ?? options.get(`--${family}-model`) ?? null
    if (!model) {
      if (family === 'codex') model = 'gpt-6-luna'
      else if (family === 'claude') model = 'claude-haiku-5-5'
      else if (descriptor?.hosts_third_party_models) model = 'opencode-go/deepseek-v4.1-flash'
      else throw new Error(`set --${family}-model for ${provider}`)
    }

    return { provider, family, model, enrollment }
  })
}

export async function enrollResourceRegisterProviders(
  client,
  providerConfigs,
  { readSetupToken, privateValues = [] },
) {
  const enrolledByFamily = new Map()
  for (const config of providerConfigs) {
    if (enrolledByFamily.has(config.family)) continue
    const display = providerDescriptor(config.family)?.display_name ?? config.family
    if (config.enrollment.mode === 'setup_token') {
      const profileId = (await client.send({
        CreateProviderAccountProfile: { provider: config.family, label: `AU-11 ${display}` },
      })).ProviderAccountProfile.profile.profile_id
      const setupToken = (await readSetupToken()).trim()
      privateValues.push(setupToken)
      if (!setupToken.startsWith('sk-ant-oat01-')) {
        throw new Error('feed the coordinator setup token on stdin')
      }
      await client.send({
        SetProviderAccountCredential: {
          session_id: null,
          agent_id: null,
          provider: config.family,
          account_profile: profileId,
          value: setupToken,
          run: false,
          overwrite: false,
        },
      })
      const verified = (await client.send({
        RefreshProviderAccountProfile: { provider: config.family, account_profile: profileId },
      })).ProviderAccountProfile.profile
      if (verified.auth_state === 'Unauthorized') {
        throw new Error(`${display} provider 401/unauthorized during product profile verification; report to coordinator`)
      }
      enrolledByFamily.set(config.family, profileId)
      continue
    }

    const profileId = (await client.send({
      LinkProviderAccountProfile: {
        provider: config.family,
        label: `AU-11 ${display}`,
        path: config.enrollment.scopePath,
      },
    })).ProviderAccountProfile.profile.profile_id
    const verified = (await client.send({
      RefreshProviderAccountProfile: { provider: config.family, account_profile: profileId },
    })).ProviderAccountProfile.profile
    if (verified.auth_state === 'Unauthorized') {
      throw new Error(`${display} provider 401/unauthorized during product profile verification; report to coordinator`)
    }
    enrolledByFamily.set(config.family, profileId)
  }
  return enrolledByFamily
}
