import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'

test('code outside the registry cannot construct a live Room card', () => {
  const work = mkdtempSync(join(tmpdir(), 'runtime-card-'))
  try {
    const boundarySource = readFileSync(new URL('../apps/kernel/base/src/boundary_types.rs', import.meta.url), 'utf8')
    const liveRoomMatch = boundarySource.match(/(pub struct LiveRoomInteraction \{[\s\S]*?\n\}\n\nimpl LiveRoomInteraction \{[\s\S]*?\n\})/)
    assert.ok(liveRoomMatch, 'apps/kernel/base/src/boundary_types.rs must define LiveRoomInteraction and its impl')
    const baseSource = join(work, 'chariox_kernel_base.rs')
    const baseLib = join(work, 'libchariox_kernel_base.rlib')
    writeFileSync(baseSource, `
      pub mod session { pub struct RuntimeInteraction; }
      pub mod boundary_types {
        use crate::session::RuntimeInteraction;
        ${liveRoomMatch[1]}
      }
    `)
    const baseBuild = spawnSync(
      'rustc',
      ['--edition=2021', '--crate-type=lib', '--crate-name=chariox_kernel_base', '-o', baseLib, baseSource],
      { encoding: 'utf8' },
    )
    assert.equal(baseBuild.status, 0, baseBuild.error?.message ?? baseBuild.stderr)

    const production = fileURLToPath(new URL('../apps/kernel/state/src/runtime/state/runtime_interaction_owned_state/card_registry/live_room_interaction.rs', import.meta.url))
    const input = join(work, 'probe.rs')
    const compile = (entry) => {
      writeFileSync(input, `
        pub mod registry {
          #[path = ${JSON.stringify(production)}]
          pub mod live_room_interaction;
          pub fn admit() -> live_room_interaction::LiveRoomInteraction {
            live_room_interaction::LiveRoomInteraction::admitted(chariox_kernel_base::session::RuntimeInteraction)
          }
        }
        fn main() { ${entry} }
      `)
      return spawnSync(
        'rustc',
        ['--edition=2021', '--emit=metadata', '--extern', `chariox_kernel_base=${baseLib}`, '--out-dir', work, input],
        { encoding: 'utf8' },
      )
    }
    const normal = compile('registry::admit();')
    assert.equal(normal.status, 0, normal.error?.message ?? normal.stderr)
    const raw = compile('let _ = registry::live_room_interaction::LiveRoomInteraction { presentation: chariox_kernel_base::session::RuntimeInteraction };')
    assert.notEqual(raw.status, 0)
    assert.match(raw.stderr, /error\[E0451\].*field.*presentation.*private/)
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
})
