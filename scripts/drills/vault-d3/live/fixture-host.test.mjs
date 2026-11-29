import assert from "node:assert/strict"
import { test } from "node:test"
import { fixtureCommand, fixtureSshArgs, restartFixtures, scanWithNeedle } from "./fixture-host.mjs"

const settings = ["D3_FIXTURE_SSH_HOST", "D3_FIXTURE_SSH_KEY", "D3_FIXTURE_PUBLIC_HOST"]
function withSettings(values, action) {
  const previous = settings.map(name => process.env[name])
  try {
    for (const name of settings) {
      if (values[name] === undefined) delete process.env[name]
      else process.env[name] = values[name]
    }
    action()
  } finally {
    settings.forEach((name, i) => {
      if (previous[i] === undefined) delete process.env[name]
      else process.env[name] = previous[i]
    })
  }
}
const explicit = { D3_FIXTURE_SSH_HOST: "fixture-user@fixture.example.invalid", D3_FIXTURE_SSH_KEY: "/fixture-only/id_ed25519" }

test("SSH arguments use only the explicit fixture destination and key-file path", () => {
  withSettings(explicit, () => assert.deepEqual(fixtureSshArgs(), ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-i", explicit.D3_FIXTURE_SSH_KEY, explicit.D3_FIXTURE_SSH_HOST]))
})

test("missing or blank SSH settings refuse before running a command", () => {
  for (const name of settings.slice(0, 2)) {
    for (const value of [undefined, "", "  "]) {
      withSettings({ ...explicit, [name]: value }, () => {
        assert.throws(() => fixtureCommand("true"), { message: new RegExp(`Set ${name} explicitly`) })
      })
    }
  }
})

test("fixture restart needs an explicit public hostname before SSH starts", () => {
  for (const value of [undefined, "", "  "]) {
    withSettings({ ...explicit, D3_FIXTURE_PUBLIC_HOST: value }, () => assert.throws(() => restartFixtures(), /Set D3_FIXTURE_PUBLIC_HOST explicitly/))
  }
})

test("a remote needle requires transport configuration before starting the scanner", () => {
  withSettings({}, () => assert.throws(() => scanWithNeedle({ source: { fixture: "/fixture-only/needle" }, scanner: "/not-started/scanner.mjs", args: [] }), /Set D3_FIXTURE_SSH_KEY explicitly/))
})
