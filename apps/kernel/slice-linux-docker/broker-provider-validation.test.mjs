import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { readFileSync } from "node:fs"
import test from "node:test"
import { fileURLToPath } from "node:url"

const broker = fileURLToPath(new URL("./managed-docker-broker.mjs", import.meta.url))
const registry = JSON.parse(readFileSync(new URL("../../../fixtures/provider-registry.json", import.meta.url), "utf8"))

function validateProvisioner(action, extraEnv) {
  return spawnSync(process.execPath, [broker, "--validate-request"], {
    encoding: "utf8",
    input: JSON.stringify({
      kind: "provisioner",
      action,
      environment: {
        CHARIOX_SLICE_ID: "slice-dev",
        CHARIOX_SLICE_NAME: "chariox-slice-dev",
        CHARIOX_SLICE_HOME_VOLUME: "chariox-slice-dev-home",
        ...extraEnv,
      },
      files: [],
    }),
  })
}

test("broker accepts every registered provider id (including antigravity) for auth and login actions", () => {
  for (const provider of registry.providers) {
    const auth = validateProvisioner("remove-provider-auth", { CHARIOX_SLICE_AUTH_PROVIDER: provider.id })
    assert.equal(auth.status, 0, `auth rejected ${provider.id}: ${auth.stderr}`)

    const login = validateProvisioner("start-provider-login", { CHARIOX_SLICE_LOGIN_PROVIDER: provider.id })
    assert.equal(login.status, 0, `login rejected ${provider.id}: ${login.stderr}`)

    if (provider.hosts_third_party_models) {
      const subAuth = validateProvisioner("remove-provider-auth", { CHARIOX_SLICE_AUTH_PROVIDER: `${provider.id}:zen` })
      assert.equal(subAuth.status, 0, `auth rejected ${provider.id}:zen: ${subAuth.stderr}`)
      const subLogin = validateProvisioner("start-provider-login", { CHARIOX_SLICE_LOGIN_PROVIDER: `${provider.id}:zen` })
      assert.equal(subLogin.status, 0, `login rejected ${provider.id}:zen: ${subLogin.stderr}`)
    }
  }

  assert.equal(validateProvisioner("remove-provider-auth", { CHARIOX_SLICE_AUTH_PROVIDER: "all" }).status, 0)
  assert.equal(validateProvisioner("remove-provider-auth", { CHARIOX_SLICE_AUTH_PROVIDER: "github" }).status, 0)
  assert.equal(validateProvisioner("start-provider-login", { CHARIOX_SLICE_LOGIN_PROVIDER: "github" }).status, 0)
})

test("broker rejects unregistered or malformed auth and login provider values", () => {
  for (const bad of ["unknown-provider", "antigravity;rm", "all:sub", "claude:sub"]) {
    const auth = validateProvisioner("remove-provider-auth", { CHARIOX_SLICE_AUTH_PROVIDER: bad })
    assert.notEqual(auth.status, 0, `auth should reject ${bad}`)
    assert.match(auth.stderr, /CHARIOX_SLICE_AUTH_PROVIDER is invalid/)
  }
  for (const bad of ["all", "unknown-provider", "antigravity;rm", "claude:sub"]) {
    const login = validateProvisioner("start-provider-login", { CHARIOX_SLICE_LOGIN_PROVIDER: bad })
    assert.notEqual(login.status, 0, `login should reject ${bad}`)
    assert.match(login.stderr, /CHARIOX_SLICE_LOGIN_PROVIDER is invalid/)
  }
})
