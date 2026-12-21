import path from 'node:path'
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
