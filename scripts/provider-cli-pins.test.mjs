// MP-08/MP-11: fixtures/provider-clis.json is the shared CLI pin source for CI, slices, and publication.
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { loadProviderClis, npmProviderCliEntries } from './lib/provider-cli-install.mjs'

const root = new URL('../', import.meta.url)
const clis = loadProviderClis()
const npmEntries = npmProviderCliEntries(clis)
assert.ok(npmEntries.length > 0, 'provider-clis.json defines at least one npm-installed provider CLI')
for (const entry of npmEntries) assert.match(entry.version, /^\d+\.\d+\.\d+$/)

for (const [name, directory, dockerfilePath] of [
  ['headed slice', 'apps/kernel/slice-linux-docker', 'apps/kernel/slice-linux-docker/docker/Dockerfile'],
  ['publication', 'docker/publication', 'docker/publication/Dockerfile'],
]) {
  test(`${name} provider package, lock and build checks match fixtures/provider-clis.json`, async () => {
    const manifest = JSON.parse(await readFile(new URL(`${directory}/toolchain/package.json`, root), 'utf8'))
    const lock = JSON.parse(await readFile(new URL(`${directory}/toolchain/package-lock.json`, root), 'utf8'))
    for (const entry of npmEntries) {
      assert.equal(manifest.dependencies[entry.package], entry.version, `${name} ${entry.package} manifest drift`)
      assert.equal(lock.packages[''].dependencies[entry.package], entry.version, `${name} ${entry.package} lock root drift`)
      assert.equal(lock.packages[`node_modules/${entry.package}`].version, entry.version, `${name} ${entry.package} installed lock drift`)
    }
    const dockerfile = await readFile(new URL(dockerfilePath, root), 'utf8')
    assert.match(dockerfile, /COPY fixtures\/provider-clis\.json scripts\/lib\/provider-cli-install\.mjs \.\//)
    assert.ok(
      dockerfile.includes('node ./provider-cli-install.mjs --verify --file ./provider-clis.json --bin-dir node_modules/.bin'),
      `${name} build must verify installed CLI versions against fixtures/provider-clis.json`,
    )
    if (name === 'publication') {
      for (const entry of npmEntries) {
        const argName = `CHARIOX_${entry.id.toUpperCase()}_VERSION`
        assert.ok(dockerfile.includes(`ARG ${argName}=${entry.version}\n`), `publication ${argName} label default drift`)
      }
    }
  })
}

test('CI and Lume provisioning install provider CLIs from fixtures/provider-clis.json', async () => {
  const ci = await readFile(new URL('.github/workflows/ci.yml', root), 'utf8')
  assert.ok(ci.includes('npm install --global $(node scripts/lib/provider-cli-install.mjs)'))
  assert.ok(ci.includes('node scripts/lib/provider-cli-install.mjs --verify'))

  const lume = await readFile(new URL('apps/kernel/slice-linux-lume/scripts/provision-linux-lume-slice.sh', root), 'utf8')
  assert.ok(lume.includes('fixtures/provider-clis.json scripts/lib/provider-cli-install.mjs'))
  assert.ok(lume.includes('need_sudo npm install -g $(node "$REMOTE_ROOT/src/scripts/lib/provider-cli-install.mjs")'))
  assert.ok(lume.includes('node "$REMOTE_ROOT/src/scripts/lib/provider-cli-install.mjs" --verify'))
})

test('Claude Code pin satisfies the version the kernel credential check requires', async () => {
  const probe = await readFile(new URL('apps/kernel/src/provider/claude/usage_probe.rs', root), 'utf8')
  const required = probe.match(/CLAUDE_CREDENTIAL_CHECK_MIN_CODE_VERSION: &str = "(\d+\.\d+\.\d+)"/)?.[1]
  assert.ok(required, 'usage_probe.rs declares the minimum Claude Code version')
  const parts = version => version.split('.').map(Number)
  const [pinned, minimum] = [parts(clis.claude.version), parts(required)]
  const older = pinned.some((part, i) => pinned.slice(0, i).every((p, j) => p === minimum[j]) && part < minimum[i])
  assert.ok(!older, `managed image pins Claude Code ${clis.claude.version}; the credential check needs ${required}`)
})
