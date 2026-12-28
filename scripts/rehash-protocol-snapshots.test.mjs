// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { test } from 'node:test'
import { makeRepo } from './lib/check-fixture.mjs'
import { closing } from './lib/rust-scan.mjs'
import { rustCode } from './lib/rust-production-source.mjs'
import { failedTests, fileTestFilters, hashModules, isEntryPoint, mismatches, modulePath, protocolExpectation, replaceLiteral } from './rehash-protocol-snapshots.mjs'

const a = 'a'.repeat(64)
const b = 'b'.repeat(64)
const panic = (file, left, right) => `thread 't' (1) panicked at ${file}:12:5:\nassertion \`left == right\` failed\n  left: "${left}"\n right: "${right}"\n`

test('a failed hash assertion yields the file, the computed hash and the pinned one', () => {
  const found = mismatches(panic('apps/kernel/src/x.rs', a, b) + 'noise\n' + panic('apps/kernel/src/y.rs', b, a))
  assert.deepEqual(found.map(({ file, left, right }) => [file, left, right]), [['apps/kernel/src/x.rs', a, b], ['apps/kernel/src/y.rs', b, a]])
})

test('a failed hash assertion without the old "assertion failed" header is a mismatch too', () => {
  const found = mismatches(`thread 't' (1) panicked at apps/kernel/src/z.rs:12:5:\n  left: "${a}"\n right: "${b}"\n`)
  assert.deepEqual(found.map(({ file, left, right }) => [file, left, right]), [['apps/kernel/src/z.rs', a, b]])
})

test('a wrapped hash failure keeps the registered libtest name', () => {
  const output = '---- local::api::wrapped_protocol stdout ----\n' + panic('apps/kernel/base/src/local/api.rs', a, b)
  assert.equal(mismatches(output)[0].test, 'local::api::wrapped_protocol')
})

test('an assertion that is not two hashes is not a mismatch', () => {
  assert.deepEqual(mismatches('panicked at x.rs:1:1:\nassertion `left == right` failed\n  left: Number(1)\n right: Number(2)\n'), [])
})

test('the pinned literal is replaced once, and only when it is one literal', () => {
  assert.equal(replaceLiteral(`x("${b}")`, a, b), `x("${a}")`)
  assert.equal(replaceLiteral(`x("${b}") y("${b}")`, a, b), null)
  assert.equal(replaceLiteral('x()', a, b), null)
})

test('a source file becomes the module path the test filter needs', () => {
  assert.equal(modulePath('apps/kernel/src/runtime/router/tests/m23_metaagent_runtime_tools/cross_room_cards.rs'), 'runtime::router::tests::m23_metaagent_runtime_tools::cross_room_cards')
  assert.equal(modulePath('apps/kernel/src/local/api/tests.rs'), 'local::api::tests')
  assert.equal(modulePath('apps/kernel/state/src/runtime/state/mod.rs'), 'runtime::state')
  assert.equal(modulePath('apps/kernel/state/src/runtime/state/example.rs'), 'runtime::state::example')
})

test('the modules to run include the hash tests no name filter would find', () => {
  const modules = hashModules()
  assert.ok(modules.includes('runtime::router::tests::m23_metaagent_runtime_tools::cross_room_cards'))
  assert.ok(modules.includes('local::api::tests::protocol_shapes::workflow_gate'))
  assert.ok(modules.includes('transport::relay_peer::snapshot_wire'))
  assert.ok(!modules.includes('transport::room_browser_snapshot_wire'))
})

test('row 1252: parent module files with child submodules narrow to their own hash tests instead of pulling in unrelated child suites', () => {
  const modules = hashModules()
  assert.ok(!modules.includes('lib_tests'), 'bare lib_tests would pull hundreds of unrelated lib_tests::* integration tests')
  assert.ok(!modules.includes('prompt_assembly'), 'prompt_assembly only holds production legacy hashes, not snapshot tests')
  assert.ok(!modules.includes('transport::mcp_server::tests'), 'bare transport::mcp_server::tests would pull all mcp_server child submodules')
  assert.ok(!modules.includes('transport::relay_peer'), 'bare transport::relay_peer would pull unrelated relay_peer child tests')
  assert.ok(modules.includes('lib_tests::relay_leased_prompt_execution_profile_shape_is_versioned_and_required'))
  assert.ok(modules.includes('lib_tests::relay_peer_archive_resume_state_shape_and_hash'))
  assert.ok(modules.includes('transport::mcp_server::tests::primitive_mcp_result_shape_is_versioned_and_hashed'))
  assert.ok(modules.includes('transport::relay_peer::tests::leased_completion_provider_termination_shape_is_versioned'))
})

test('row 1252: fileTestFilters narrows parent modules accurately and preserves leaf and helper fallbacks', () => {
  const parentWithTests = `
    mod heavy_child;
    #[test]
    fn pin_one() { assert_eq!(x, "${a}"); }
    #[cfg(test)]
    mod tests {
      #[tokio::test(flavor = "multi_thread")]
      async fn pin_two() { assert_eq!(y, "${b}"); }
    }
  `
  assert.deepEqual(fileTestFilters('apps/kernel/src/parent.rs', parentWithTests), [
    'parent::pin_one',
    'parent::tests::pin_two',
  ])

  const parentWithHelperInInlineMod = `
    mod heavy_child;
    #[cfg(test)]
    mod tests {
      fn check_helper() { assert_eq!(x, "${a}"); }
      #[test]
      fn runs_helper() { check_helper(); }
    }
  `
  assert.deepEqual(fileTestFilters('apps/kernel/src/parent.rs', parentWithHelperInInlineMod), [
    'parent::tests',
  ])

  const parentWithProdConstsOnly = `
    mod heavy_child;
    const LEGACY_HASHES: &[&str] = &["${a}"];
    // comment hash "${b}"
  `
  assert.deepEqual(fileTestFilters('apps/kernel/src/prompt_like.rs', parentWithProdConstsOnly), [])

  const leaf = `fn helper() { assert_eq!(x, "${a}"); }\n#[test] fn run() { helper(); }\n`
  assert.deepEqual(fileTestFilters('apps/kernel/src/leaf_tests.rs', leaf), ['leaf_tests'])
})

test('the entry point is recognised when the checkout path has a space', () => {
  const script = '/home/user/My Projects/chariox/scripts/rehash-protocol-snapshots.mjs'
  assert.equal(isEntryPoint(pathToFileURL(script).href, script), true)
  assert.equal(isEntryPoint(pathToFileURL(script).href, '/home/user/other.mjs'), false)
  assert.equal(isEntryPoint(pathToFileURL(script).href, undefined), false)
})

test('the command runs cargo in a checkout whose path has a space, and records the pins there', () => {
  const base = mkdtempSync(join(tmpdir(), 'rehash '))
  try {
    const checkout = join(base, 'My Projects', 'chariox')
    const here = dirname(new URL(import.meta.url).pathname.replaceAll('%20', ' '))
    for (const path of ['scripts/rehash-protocol-snapshots.mjs', 'scripts/lib/protocol-hash-pins.mjs', 'scripts/lib/protocol-versions.mjs', 'scripts/lib/rust-production-source.mjs', 'scripts/lib/rust-scan.mjs']) {
      mkdirSync(dirname(join(checkout, path)), { recursive: true })
      cpSync(join(here, '..', path), join(checkout, path))
    }
    mkdirSync(join(checkout, 'apps/kernel/base/src/local/api'), { recursive: true })
    mkdirSync(join(checkout, 'apps/kernel/base/src/transport'), { recursive: true })
    mkdirSync(join(checkout, 'apps/kernel/src'), { recursive: true })
    writeFileSync(join(checkout, 'apps/kernel/base/src/local/api/types.rs'), 'pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = 7;\n')
    writeFileSync(join(checkout, 'apps/kernel/base/src/transport/relay_peer.rs'), 'pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 3;\n')
    mkdirSync(join(checkout, 'fixtures'))
    writeFileSync(join(checkout, 'fixtures/protocol-hash-pins.json'), JSON.stringify({ local: 7, relayPeer: 3 }))
    writeFileSync(join(checkout, 'apps/kernel/src/fixture.rs'), '"'+b+'";\n')
    assert.equal(spawnSync('git', ['init', '-q'], { cwd: checkout }).status, 0)
    assert.equal(spawnSync('git', ['add', '-A'], { cwd: checkout }).status, 0)
    const bin = join(base, 'bin')
    mkdirSync(bin)
    writeFileSync(join(bin, 'cargo'), `#!/bin/sh\npwd > "${base}/cargo-cwd"\nexit 0\n`)
    chmodSync(join(bin, 'cargo'), 0o755)
    const run = spawnSync('node', [join(checkout, 'scripts/rehash-protocol-snapshots.mjs')], { cwd: base, encoding: 'utf8', env: { ...process.env, PATH: `${bin}:${process.env.PATH}` } })
    assert.equal(run.status, 0, run.stderr)
    assert.match(run.stdout, /protocol tests pass for 7\/3/)
    assert.ok(existsSync(join(base, 'cargo-cwd')), 'cargo was never run: the entry point was not recognised or the working directory does not exist')
    assert.equal(readFileSync(join(base, 'cargo-cwd'), 'utf8').trim(), checkout)
    assert.deepEqual(JSON.parse(readFileSync(join(checkout, 'fixtures/protocol-hash-pins.json'), 'utf8')), { local: 7, relayPeer: 3 })
  } finally { rmSync(base, { recursive: true, force: true }) }
})

// Exercise the canonical entry point with fixture Cargo output, never a compiler.
function guardedFixture(t, { pinsText = '{"local":7,"relayPeer":3}', local = 8, scenario = 'success', sameFile = false } = {}) {
  const aliased = scenario.startsWith('module-alias')
  const protocol = aliased ? 'apps/kernel/base/src/transport/room_browser_snapshot_wire.rs' : 'apps/kernel/src/local/api/tests/protocol_shapes/row403.rs'
  const unrelated = sameFile ? protocol : 'apps/kernel/src/runtime/row403_vault.rs'
  const secretPin = 'd'.repeat(64), secretComputed = 'c'.repeat(64)
  let protocolBody = `${scenario === 'wrapped' ? '' : '#[test]'}\nfn protocol_hash() {\n let wire = serde_json::json!({"local": LOCAL_DAEMON_PROTOCOL_VERSION});\n assert_eq!(format!("{:x}", Sha256::digest(serde_json::to_vec(&wire).unwrap())), "${b}");\n}\n`
  if (aliased) {
    protocolBody = readFileSync(new URL('../apps/kernel/base/src/transport/room_browser_snapshot_wire.rs', import.meta.url), 'utf8')
    const pins = [...protocolBody.matchAll(/"([0-9a-f]{64})"/g)]
    assert.equal(pins.length, 1)
    protocolBody = protocolBody.replace(pins[0][1], b)
  }
  if (scenario === 'string-snapshot') protocolBody = protocolBody.replace('serde_json::to_vec(&wire).unwrap()', 'serde_json::to_string(&wire).unwrap().as_bytes()')
  if (scenario.startsWith('split')) {
    protocolBody = readFileSync(new URL('../apps/kernel/src/local/api/tests/protocol_shapes/person_inbox.rs', import.meta.url), 'utf8')
    const pins = [...protocolBody.matchAll(/"([0-9a-f]{64})"/g)]
    assert.equal(pins.length, 1, 'the actual Inbox layout must hold one digest expectation')
    protocolBody = protocolBody.replace(pins[0][1], b)
    if (scenario === 'split-unrelated') protocolBody = protocolBody.replace('include_bytes!("person-inbox-1012.json")', 'include_bytes!("unrelated-vault.json")')
    if (scenario === 'split-comment') protocolBody = protocolBody.replace('    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);', '    // assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);')
    if (scenario === 'split-no-roundtrip') protocolBody = protocolBody.replaceAll('LocalDaemonRequest', 'serde_json::Value').replaceAll('LocalDaemonResponse', 'serde_json::Value')
  }
  const unrelatedBody = `#[test]\nfn vault_hash() {\n assert_eq!(format!("{:x}", Sha256::digest(b"unrelated")), "${secretPin}");\n}\n`
  const sources = {
    'apps/kernel/base/src/local/api/types.rs': `pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = ${local};\n`,
    'apps/kernel/base/src/transport/relay_peer.rs': (aliased ? '#[path = "room_browser_snapshot_wire.rs"]\nmod snapshot_wire;\n' : '') + 'pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 3;\n',
    [protocol]: protocolBody + (scenario === 'wrapped' ? '#[test]\nfn wrapped_protocol() { protocol_hash(); }\n' : '') + (sameFile ? unrelatedBody : ''),
    ...(!sameFile ? { [unrelated]: unrelatedBody } : {}),
  }
  if (pinsText !== null) sources['fixtures/protocol-hash-pins.json'] = pinsText
  const here = dirname(new URL(import.meta.url).pathname.replaceAll('%20', ' '))
  for (const path of ['scripts/rehash-protocol-snapshots.mjs', 'scripts/lib/protocol-hash-pins.mjs', 'scripts/lib/protocol-versions.mjs', 'scripts/lib/rust-production-source.mjs', 'scripts/lib/rust-scan.mjs']) {
    sources[path] = readFileSync(join(here, '..', path), 'utf8')
  }
  const r = makeRepo(sources)
  t.after(() => r.dispose())
  chmodSync(r.root, 0o755)
  mkdirSync(join(r.root, 'run-evidence'))
  chmodSync(join(r.root, 'run-evidence'), 0o777)
  const bin = join(r.root, 'bin')
  mkdirSync(bin)
  writeFileSync(join(bin, 'cargo'), `#!${process.execPath}
const fs=require('node:fs');
fs.writeFileSync('run-evidence/cargo-called','called');
const protocol=${JSON.stringify(protocol)},unrelated=${JSON.stringify(unrelated)},scenario=${JSON.stringify(scenario)};
if(scenario==='success')process.exit(0);
const pending=fs.readFileSync(protocol,'utf8').includes(${JSON.stringify(`"${b}"`)});
const other=fs.readFileSync(unrelated,'utf8').includes(${JSON.stringify(`"${secretPin}"`)});
const failures=[];let output='';
const nl=${JSON.stringify('\n')};
const moduleOf=file=>file===protocol&&scenario==='module-alias'?'transport::relay_peer::snapshot_wire':file.replace(/^apps\\/kernel\\/(?:base\\/)?src\\//,'').slice(0,-3).split('/').join('::');
const mismatch=(file,name,left,right)=>{output+=["thread '"+moduleOf(file)+'::'+name+"' (1) panicked at "+file+':4:2:','  left: "'+left+'"',' right: "'+right+'"',''].join(nl);failures.push(moduleOf(file)+'::'+name)};
if(pending&&scenario==='wrapped')output+='---- '+moduleOf(protocol)+'::wrapped_protocol stdout ----'+nl;
if(pending)mismatch(protocol,scenario==='wrapped'?'wrapped_protocol':scenario.startsWith('module-alias')?'tests::peer_snapshot_wire_protocol_snapshot_and_hash':scenario.startsWith('split')?'person_inbox_1012_snapshot_and_hash':'protocol_hash',${JSON.stringify(a)},${JSON.stringify(b)});
if((scenario==='mixed-hash'||scenario==='same-file')&&other)mismatch(unrelated,'vault_hash',${JSON.stringify(secretComputed)},${JSON.stringify(secretPin)});
if(scenario==='mixed-nonhash'){output+='an ordinary unrelated assertion failed'+nl;failures.push(moduleOf(unrelated)+'::ordinary_failure')}
if(!failures.length)process.exit(0);
process.stdout.write(output+nl+'failures:'+nl+failures.map(name=>'    '+name).join(nl)+nl);process.exit(101);
`)
  chmodSync(join(bin, 'cargo'), 0o755)
  const syntax = spawnSync(process.execPath, ['--check', join(bin, 'cargo')], { encoding: 'utf8' })
  assert.equal(syntax.status, 0, syntax.stderr)
  const pins = join(r.root, 'fixtures/protocol-hash-pins.json')
  const paths = [...new Set(['fixtures/protocol-hash-pins.json', protocol, unrelated])]
  const snapshot = () => Object.fromEntries(paths.map(path => [path, existsSync(join(r.root, path)) ? readFileSync(join(r.root, path), 'utf8') : null]))
  return {
    root: r.root, pins, protocol, unrelated, snapshot,
    run: ({ readGuard = false, ...options } = {}) => spawnSync(process.execPath, [...(readGuard ? [
      '--permission', '--allow-child-process',
      `--allow-fs-read=${join(r.root, 'scripts')}`,
      `--allow-fs-read=${join(r.root, 'apps/kernel/base/src/local/api/types.rs')}`,
      `--allow-fs-read=${join(r.root, 'apps/kernel/base/src/transport/relay_peer.rs')}`,
    ] : []), join(r.root, 'scripts/rehash-protocol-snapshots.mjs')], {
      cwd: r.root, encoding: 'utf8', env: { ...process.env, PATH: `${bin}:${process.env.PATH}` }, ...options,
    }),
    called: () => existsSync(join(r.root, 'run-evidence/cargo-called')),
  }
}

for (const [name, pinsText] of [
  ['missing', null], ['malformed', '{'], ['null', 'null'], ['array', '[]'],
  ['missing peer', '{"local":7}'], ['wrong type', '{"local":"7","relayPeer":3}'],
  ['invalid version', '{"local":0,"relayPeer":3}'],
]) test(`${name} pins fail before Cargo or any file changes`, t => {
  const f = guardedFixture(t, { pinsText })
  const before = f.snapshot(), result = f.run()
  assert.ifError(result.error)
  assert.equal(result.status, 1, result.stderr)
  assert.equal(f.called(), false, 'metadata must be validated before tests can authorize a rewrite')
  assert.deepEqual(f.snapshot(), before)
})

test('unreadable pins fail before Cargo or any file changes', t => {
  const f = guardedFixture(t)
  const before = f.snapshot()
  const result = f.run({ readGuard: true })
  assert.ifError(result.error)
  assert.equal(result.status, 1, result.stderr)
  assert.match(result.stderr, /fixtures\/protocol-hash-pins\.json/)
  assert.equal(f.called(), false)
  assert.deepEqual(f.snapshot(), before)
})

test('a matching version never rewrites failed expectations', t => {
  const f = guardedFixture(t, { local: 7, scenario: 'protocol' })
  const before = f.snapshot(), result = f.run()
  assert.equal(result.status, 1)
  assert.deepEqual(f.snapshot(), before)
})

test('a matching successful version preserves the pins bytes too', t => {
  const f = guardedFixture(t, { local: 7, pinsText: '{"relayPeer":3,"local":7}\n' })
  const before = f.snapshot(), result = f.run()
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(f.snapshot(), before)
})

test('a valid intended bump changes only its protocol expectation and pins', t => {
  const f = guardedFixture(t, { scenario: 'protocol' })
  const before = f.snapshot(), result = f.run(), after = f.snapshot()
  assert.equal(result.status, 0, result.stderr)
  assert.equal(after[f.protocol], before[f.protocol].replace(`"${b}"`, `"${a}"`))
  assert.equal(after[f.unrelated], before[f.unrelated])
  assert.deepEqual(JSON.parse(after['fixtures/protocol-hash-pins.json']), { local: 8, relayPeer: 3 })
})

test('a valid bump rewrites a protocol helper reported through its registered wrapper', t => {
  const f = guardedFixture(t, { scenario: 'wrapped' })
  const before = f.snapshot(), result = f.run(), after = f.snapshot()
  assert.equal(result.status, 0, result.stderr)
  assert.equal(after[f.protocol], before[f.protocol].replace(`"${b}"`, `"${a}"`))
  assert.equal(after[f.unrelated], before[f.unrelated])
})

for (const scenario of ['mixed-hash', 'same-file', 'mixed-nonhash']) test(`${scenario} failures stay failures without changing expectations`, t => {
  const f = guardedFixture(t, { scenario, sameFile: scenario === 'same-file' })
  const before = f.snapshot(), result = f.run()
  assert.equal(result.status, 1, result.stderr)
  assert.deepEqual(f.snapshot(), before)
})


test('the actual Inbox digest is owned by its versioned round-trip companion', t => {
  const f = guardedFixture(t, { scenario: 'split' })
  const before = f.snapshot(), run = f.run(), after = f.snapshot()
  assert.equal(run.status, 0, run.stderr)
  assert.equal(after[f.protocol], before[f.protocol].replace(`"${b}"`, `"${a}"`))
  assert.equal(after[f.unrelated], before[f.unrelated])
})
for (const scenario of ['split-unrelated', 'split-comment', 'split-no-roundtrip']) test(`${scenario} does not acquire another fixture's version authority`, t => {
  const f = guardedFixture(t, { scenario })
  const before = f.snapshot(), run = f.run()
  assert.equal(run.status, 1, run.stderr)
  assert.deepEqual(f.snapshot(), before)
})


test('an intended bump recognizes the versioned JSON string bytes used by agent_peek', t => {
  const r = guardedFixture(t, { scenario: 'string-snapshot' })
  const before = r.snapshot()
  const run = r.run()
  assert.equal(run.status, 0, run.stderr)
  assert.equal(r.snapshot()[r.protocol], before[r.protocol].replace(b, a))
  assert.equal(r.snapshot()[r.unrelated], before[r.unrelated])
  assert.deepEqual(JSON.parse(readFileSync(r.pins, 'utf8')), { local: 8, relayPeer: 3 })
})


// Real source layouts: their current digest literals remain in the owner files.
for (const [module, owner] of [
  ['browser_mirror', 'browser_mirror2_font_cache_1011_shape_is_pinned'],
  ['client_catalog_revisions', 'client_catalog_revisions_534_142_are_versioned_and_hashed'],
  ['cloud_relay', 'relay_status_control_capabilities_are_versioned_and_hashed'],
  ['kernel_gateway', 'kernel_gateway_protocol_568_shapes_and_hash'],
  ['owner_handoff', 'mp08_mp10_mp11_owner_handoff_protocol_477_snapshot_and_hash'],
  ['panes_history', 'panes_history_508_range_steering_and_initial_content_snapshot'],
  ['payment_card', 'payment_card_1002_shapes_are_pinned'],
  ['provider_usage_activity', 'local_daemon_protocol_provider_run_usage_shape_is_versioned'],
  ['remote_agent_binding_worktree', 'mp11_remote_agent_binding_worktree_1000_snapshot_and_hash'],
  ['session_outline_tool_images', 'mp10_session_outline_tool_image_count_1000_snapshot_and_hash'],
  ['web_bot_auth', 'web_bot_auth_project_opt_in_protocol_shape_and_hash'],
]) test(`the current ${module} digest retains its version and dataflow owner`, () => {
  const file = `apps/kernel/src/local/api/tests/protocol_shapes/${module}.rs`
  const source = readFileSync(new URL(`../${file}`, import.meta.url), 'utf8')
  const code = rustCode(source), fn = code.indexOf(`fn ${owner}(`)
  assert.ok(fn >= 0)
  const args = code.indexOf('(', fn), open = code.indexOf('{', closing(code, args) + 1), end = closing(code, open)
  const pins = [...source.slice(open, end).matchAll(/"([0-9a-f]{64})"/g)]
  assert.ok(pins.length > 0)
  for (const pin of pins) assert.equal(protocolExpectation(file, source, pin[1]), `local::api::tests::protocol_shapes::${module}::${owner}`)
})

for (const expression of [
  'format!("{:x}", Sha256::digest(b"unrelated"))',
  'format!("{:x}", Sha256::digest(serde_json::to_vec(&serde_json::json!({"unrelated": true})).unwrap()))',
]) test(`a version check does not authorize unrelated bytes: ${expression}`, () => {
  const file = 'apps/kernel/src/local/api/tests/protocol_shapes/unrelated.rs'
  const source = `#[test] fn unrelated() { assert_eq!(LOCAL_DAEMON_PROTOCOL_VERSION, 8); assert_eq!(${expression}, "${b}"); }`
  assert.equal(protocolExpectation(file, source, b), null)
})

test('a shadowed digest cannot borrow the earlier protocol value', () => {
  const file = 'apps/kernel/src/local/api/tests/protocol_shapes/unrelated.rs'
  const source = `#[test] fn unrelated() {
    let wire = serde_json::json!({"local": LOCAL_DAEMON_PROTOCOL_VERSION});
    let hash = Sha256::digest(serde_json::to_vec(&wire).unwrap());
    let hash = Sha256::digest(b"unrelated");
    assert_eq!(format!("{hash:x}"), "${b}");
  }`
  assert.equal(protocolExpectation(file, source, b), null)
})


test('an unused wire type does not authorize a source-file digest', () => {
  const file = 'apps/kernel/src/local/api/tests/protocol_shapes/unrelated.rs'
  const source = `#[test] fn unrelated() {
    assert_eq!(LOCAL_DAEMON_PROTOCOL_VERSION, 8);
    let unused = std::any::type_name::<crate::local::GetProviderCatalogRequest>();
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({"ListAgents": {}})).unwrap();
    let _wire = serde_json::to_value(request).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(include_str!("../../types/provider_control.rs").as_bytes())), "${b}");
  }`
  assert.equal(protocolExpectation(file, source, b), null)
})


for (const [label, declaration] of [
  ['type-name string', 'let value = std::any::type_name::<crate::local::GetProviderCatalogRequest>();'],
  ['shadowed value', 'let value = crate::local::GetProviderCatalogRequest { provider: None, account_profiles: Default::default(), execution_location: crate::local::ProviderCatalogExecutionLocation::Local }; let value = "unrelated";'],
  ['rebound value', 'let mut value = crate::local::GetProviderCatalogRequest { provider: None, account_profiles: Default::default(), execution_location: crate::local::ProviderCatalogExecutionLocation::Local }; value = unrelated_value();'],
]) test(`a ${label} does not establish source digest ownership`, () => {
  const file = 'apps/kernel/src/local/api/tests/protocol_shapes/unrelated.rs'
  const source = `#[test] fn unrelated() {
    assert_eq!(LOCAL_DAEMON_PROTOCOL_VERSION, 8);
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({"ListAgents": {}})).unwrap();
    ${declaration}
    let _wire = serde_json::to_value(value).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(include_str!("../../types/provider_control.rs").as_bytes())), "${b}");
  }`
  assert.equal(protocolExpectation(file, source, b), null)
})

for (const scenario of ['module-alias', 'module-alias-wrong-owner']) test(`the actual snapshot wire module alias: ${scenario}`, t => {
  const f = guardedFixture(t, { scenario })
  const before = f.snapshot(), result = f.run()
  if (scenario === 'module-alias') {
    assert.equal(result.status, 0, result.stderr)
    assert.equal(f.snapshot()[f.protocol], before[f.protocol].replace(b, a))
    assert.equal(f.snapshot()[f.unrelated], before[f.unrelated])
    assert.deepEqual(JSON.parse(f.snapshot()['fixtures/protocol-hash-pins.json']), { local: 8, relayPeer: 3 })
  } else {
    assert.equal(result.status, 1, result.stderr)
    assert.match(result.stderr, /failed test does not belong to this protocol fixture/)
    assert.deepEqual(f.snapshot(), before)
  }
})

// Row 2510: multi-crate fixture whose mock cargo enforces real cargo-test fail-fast semantics unless --no-fail-fast is passed.
function multiCrateFixture(t, { baseUnrelatedFailure = false, sameNameCollision = false } = {}) {
  const bBase = '1'.repeat(64), aBase = '2'.repeat(64)
  const bState = '3'.repeat(64), aState = '4'.repeat(64)
  const bKernel = '5'.repeat(64), aKernel = '6'.repeat(64)
  const baseFile = 'apps/kernel/base/src/local/mod.rs'
  const stateFile = 'apps/kernel/state/src/runtime/pin_state.rs'
  const kernelFile = 'apps/kernel/src/local/api/tests/protocol_shapes/row2510.rs'
  const makePinTest = (fnName, pin) =>
    `#[test]\nfn ${fnName}() {\n let wire = serde_json::json!({"local": LOCAL_DAEMON_PROTOCOL_VERSION});\n assert_eq!(format!("{:x}", Sha256::digest(serde_json::to_vec(&wire).unwrap())), "${pin}");\n}\n`
  const sources = {
    'apps/kernel/base/Cargo.toml': '[package]\nname = "chariox-kernel-base"\nversion = "0.1.0"\n',
    'apps/kernel/state/Cargo.toml': '[package]\nname = "chariox-kernel-state"\nversion = "0.1.0"\n',
    'apps/kernel/base/src/local/api/types.rs': 'pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = 8;\n',
    'apps/kernel/base/src/transport/relay_peer.rs': 'pub const RELAY_PEER_PROTOCOL_VERSION: u32 = 3;\n',
    'fixtures/protocol-hash-pins.json': '{"local":7,"relayPeer":3}\n',
    [baseFile]: makePinTest('base_protocol_hash', bBase),
    [stateFile]: makePinTest('state_protocol_hash', bState),
    [kernelFile]: makePinTest(sameNameCollision ? 'base_protocol_hash' : 'kernel_protocol_hash', bKernel),
  }
  const here = dirname(new URL(import.meta.url).pathname.replaceAll('%20', ' '))
  for (const path of ['scripts/rehash-protocol-snapshots.mjs', 'scripts/lib/protocol-hash-pins.mjs', 'scripts/lib/protocol-versions.mjs', 'scripts/lib/rust-production-source.mjs', 'scripts/lib/rust-scan.mjs']) {
    sources[path] = readFileSync(join(here, '..', path), 'utf8')
  }
  const r = makeRepo(sources)
  t.after(() => r.dispose())
  mkdirSync(join(r.root, 'run-evidence'))
  const bin = join(r.root, 'bin')
  mkdirSync(bin)
  const spec = {
    baseFile, stateFile, kernelFile,
    bBase, aBase, bState, aState, bKernel, aKernel,
    baseUnrelatedFailure, sameNameCollision,
  }
  writeFileSync(join(bin, 'cargo'), `#!${process.execPath}
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.appendFileSync('run-evidence/cargo-calls.jsonl', JSON.stringify(args) + '\\n');
const spec = ${JSON.stringify(spec)};
const noFailFast = args.includes('--no-fail-fast');
const pkgs = [];
for (let i = 0; i < args.length; i++) if (args[i] === '-p' && args[i + 1]) pkgs.push(args[i + 1]);
let anyFailed = false;
const nl = '\\n';
const emitCrate = (crateName, tests) => {
  if (!tests.length) {
    process.stdout.write('running 1 test' + nl + '.' + nl + 'test result: ok. 1 passed; 0 failed;' + nl);
    return false;
  }
  let out = 'running ' + tests.length + ' tests' + nl + 'failures:' + nl + nl;
  for (const t of tests) {
    out += '---- ' + t.name + ' stdout ----' + nl;
    out += '    indented::stdout::noise' + nl;
    if (t.left && t.right) {
      out += "thread '" + t.name + "' (1) panicked at " + t.file + ':3:2:' + nl;
      out += '  left: "' + t.left + '"' + nl + ' right: "' + t.right + '"' + nl;
    } else {
      out += "thread '" + t.name + "' panicked at unrelated assertion" + nl;
    }
    out += nl;
  }
  out += 'failures:' + nl + tests.map(t => '    ' + t.name).join(nl) + nl + nl;
  out += 'test result: FAILED. 0 passed; ' + tests.length + ' failed;' + nl;
  process.stdout.write(out);
  process.stderr.write('error: test failed, to rerun pass \`-p ' + crateName + ' --lib\`' + nl);
  return true;
};
for (const pkg of pkgs) {
  const fails = [];
  if (pkg === 'chariox-kernel-base') {
    if (fs.readFileSync(spec.baseFile, 'utf8').includes('"' + spec.bBase + '"')) {
      fails.push({ file: spec.baseFile, name: 'local::base_protocol_hash', left: spec.aBase, right: spec.bBase });
    }
    if (spec.baseUnrelatedFailure) {
      fails.push({ name: 'local::unrelated_base_failure' });
    }
  } else if (pkg === 'chariox-kernel-state') {
    if (fs.readFileSync(spec.stateFile, 'utf8').includes('"' + spec.bState + '"')) {
      fails.push({ file: spec.stateFile, name: 'runtime::pin_state::state_protocol_hash', left: spec.aState, right: spec.bState });
    }
  } else if (pkg === 'chariox-kernel') {
    if (spec.sameNameCollision) {
      fails.push({ name: 'local::base_protocol_hash' });
    } else if (fs.readFileSync(spec.kernelFile, 'utf8').includes('"' + spec.bKernel + '"')) {
      fails.push({ file: spec.kernelFile, name: 'local::api::tests::protocol_shapes::row2510::kernel_protocol_hash', left: spec.aKernel, right: spec.bKernel });
    }
  }
  if (emitCrate(pkg, fails)) {
    anyFailed = true;
    if (!noFailFast) break;
  }
}
process.exit(anyFailed ? 101 : 0);
`)
  chmodSync(join(bin, 'cargo'), 0o755)
  const paths = ['fixtures/protocol-hash-pins.json', baseFile, stateFile, kernelFile]
  const snapshot = () => Object.fromEntries(paths.map(path => [path, readFileSync(join(r.root, path), 'utf8')]))
  const calls = () => readFileSync(join(r.root, 'run-evidence/cargo-calls.jsonl'), 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
  return {
    root: r.root, baseFile, stateFile, kernelFile, bBase, aBase, bState, aState, bKernel, aKernel, snapshot, calls,
    run: () => spawnSync(process.execPath, [join(r.root, 'scripts/rehash-protocol-snapshots.mjs')], {
      cwd: r.root, encoding: 'utf8', env: { ...process.env, PATH: `${bin}:${process.env.PATH}` },
    }),
  }
}

test('row 2510: rehash rewrites all three kernel crates in one pass and confirms in the second', t => {
  const f = multiCrateFixture(t)
  const before = f.snapshot(), result = f.run(), after = f.snapshot()
  assert.equal(result.status, 0, result.stderr)
  const cargoCalls = f.calls()
  assert.equal(cargoCalls.length, 2, `expected 2 cargo test runs (1 rewrite + 1 confirm), got ${cargoCalls.length}`)
  assert.ok(cargoCalls[0].includes('--no-fail-fast'), 'first cargo test run must pass --no-fail-fast')
  assert.equal(after[f.baseFile], before[f.baseFile].replace(f.bBase, f.aBase))
  assert.equal(after[f.stateFile], before[f.stateFile].replace(f.bState, f.aState))
  assert.equal(after[f.kernelFile], before[f.kernelFile].replace(f.bKernel, f.aKernel))
  assert.deepEqual(JSON.parse(after['fixtures/protocol-hash-pins.json']), { local: 8, relayPeer: 3 })
})

test('row 2510: an unrelated failure in an earlier crate under --no-fail-fast still blocks all rewrites', t => {
  const f = multiCrateFixture(t, { baseUnrelatedFailure: true })
  const before = f.snapshot(), result = f.run()
  assert.equal(result.status, 1, 'unrelated failure in chariox-kernel-base must fail rehash')
  assert.match(result.stderr, /local::unrelated_base_failure/)
  assert.deepEqual(f.snapshot(), before)
})

test('row 2510: same-name test collision across two crates still blocks all rewrites', t => {
  const f = multiCrateFixture(t, { sameNameCollision: true })
  const before = f.snapshot(), result = f.run()
  assert.equal(result.status, 1, 'cross-crate same-name unrelated failure must fail rehash')
  assert.deepEqual(f.snapshot(), before)
})

test('row 2510: failedTests collects every crate summary block and ignores stdout lines; mismatches isolates crate sections', () => {
  const multiOutput = [
    'failures:',
    '',
    '---- base::t1 stdout ----',
    '    fake::stdout::line',
    panic('apps/kernel/base/src/local/mod.rs', a, b),
    'failures:',
    '    base::t1',
    '',
    'test result: FAILED. 0 passed; 1 failed;',
    '',
    `thread 'kernel::t2' (1) panicked at apps/kernel/src/x.rs:12:5:\n  left: "${a}"\n right: "${b}"\n`,
    'failures:',
    '    kernel::t2',
    '',
    'test result: FAILED. 0 passed; 1 failed;',
  ].join('\n')
  assert.deepEqual(failedTests(multiOutput), ['base::t1', 'kernel::t2'])
  const found = mismatches(multiOutput)
  assert.deepEqual(found.map(m => m.test), ['base::t1', 'kernel::t2'])
})
