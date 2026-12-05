# Kernel crate split

`chariox-kernel` is one crate of about 1.46M lines (957K product, 517K tests). Every edit recompiles all of it, and a first build peaks near 29 GB. Splitting it into crates only helps when the crate you edit is small and few crates sit above it.

## Where a rebuild's time goes (rustc -Ztime-passes, kernel lib test crate, b3, 2026-12-02)

- After a one-function edit, an incremental rebuild takes 98 s. Of that, 36 s goes to writing the incremental dep graph and result cache, 13.5 s to macro expansion, 11 s to symbol partitioning, about 9 s each to type checking, coherence and the monomorphization walk, and only 22 s to codegen. Almost all of it scales with the size of the crate, not with the edit. A crate a tenth the size rebuilds in about a tenth of the time.
- A non-incremental build takes 404 s and peaks at 31 GB: codegen 135 s, borrow checking 116 s, type checking 99 s, monomorphization 63 s, LLVM 58 s, coherence 47 s.
- The parallel front end (`-Zthreads=8` on the kernel crate) raised the peak to 34.5 GB and made no build faster, so the farm does not use it.

## What the module graph says (2026-12-02, at 17ff97d6896)

`scripts/kernel-crate-split/` rebuilds the graph from `crate::`, `super::`, `self::`, relative and workspace-crate `use` paths: `modgraph.py` (crate roots from the Cargo targets), then `edges.py` (a reference inside a `#[cfg(test)]` item is a test edge), then `layers.py` (cycles) or `cut.py` (what a candidate crate needs from above). Fixture tests: `python3 -m unittest scripts/kernel-crate-split/test_edges.py`. The counts are approximate (see Known limits below). Counts recomputed on 12-03 with test scopes and workspace crates.

- 1.32M of the 1.47M lines form one strongly connected component, even at second-level modules (`runtime::state::x`, `provider::x`). Ignoring test code changes nothing: `runtime`, `provider`, `transport`, `app`, `durable_state`, `local` and `session` all reference each other.
- `runtime::state` (470K lines) is built around one type. `KernelRuntimeState` has 491 `impl` blocks in 447 files. An inherent impl must live in its type's crate, so this module cannot be cut along file lines.
- A bottom crate needs items moved down from above. With `session`, `config`, `error`, `history`, `secret`, `skill`, `agent`, `workflow_code` and the small leaf services (131K lines, 9% of the crate), 151 product items and 79 test items reach up into `local`, `provider`, `transport`, `runtime` and `durable_state`. The 16K lines of leaf services alone still need 64 product items, mostly session and config types. A bottom crate makes builds faster only in proportion to its share, so about 9% for warm edits.
- The provider adapters (Claude, Codex, OpenCode, Antigravity: 56K lines) define no impls on core types. But the core calls them about 360 times through 93 names, mostly from `provider::{run_actor, service, registry}`, `runtime::state`, `local::provider_requests` and `app`. The registry's `AgentEndpointAdapter` trait covers only connect, park, resume and terminate.
- The native display worker has one upward edge, and only the binary uses it.
- `local::api::types` (the protocol types, 14.6K lines) holds 1003 of the kernel's 2621 serde derives. Derives are expanded again on every build of their crate, so a protocol crate takes far more than 1% of the per-build work out of the kernel. It embeds 179 types from `session`, `workflow_code`, `slice`, `room_terminal`, `account_profile` and others, and those must move down with it.

## Known limits of the graph script

The scripts are a planning tool: they scan Rust text with regular expressions, not a Rust parser, and nothing in the product depends on them. They do not see:
- method calls through inherent impls or traits (no type information), so references are undercounted;
- paths that macros generate or hide (`include!`, `macro_rules!` bodies, derives);
- every syntax shape. For example, a comparison inside a generic argument (`Holder<{ 2 > 1 }, T>`) can end a `#[cfg(test)]` field's scope early, so a test reference counts as production.

Each counting fix in this PR moved the item counts by up to about 15% (bottom crate 168 → 144 → 151 production items, leaf services 82 → 64) and the size of the large cycle by about 1.5% (1.34M → 1.32M lines). Those are differences between scanner versions, not a measured error bound: there is no exact count to compare against. The conclusions do not rest on the exact counts. Line counts come from the files themselves, not from references, so the 9% share that limits a bottom crate's gain is exact. The cycle holds 1117 of the 1320 modules and 90% of the lines, so it is not an artefact of a few misread references. Exact counts would need a real Rust parser (`syn` or rust-analyzer); that is a dev follow-up.

## Crates

- `chariox-kernel-display` (`apps/kernel/display`): the Linux native display worker and its C capture and codec build. The kernel's `native-display` feature turns it on. Its build script no longer runs before the kernel crate compiles.
- `chariox-kernel`: everything else, plus the binaries.

A new crate's manifest lives under `apps/kernel/<name>/`. Its root file sits in `apps/kernel/src/` next to `lib.rs`, so the module files do not move. Path-based lint lists, allow lists, tests that read sources and open PRs stay valid. The kernel re-exports each moved module at its old path, so `crate::x` and `chariox_kernel::x` keep compiling. Docker and kit builds copy `apps/kernel` whole and pick the new crates up.

## Next stages, in order of payoff

1. Provider adapters above the core. Widen `AgentEndpointAdapter` into the full adapter interface the core calls (launch, submit, drain, hand-over, login, catalog), and register the adapters from the app layer. Editing one adapter then rebuilds only its crate and the binary.
2. Split `KernelRuntimeState` into owned domain states (jobs, sudo, kernel access, tool dispatch, workflow publication and others), each reached through a trait. This is what lets `runtime::state` become several crates.
3. `chariox-kernel-protocol`: the protocol types and the wire types they embed. Then session, config, errors and leaf services below the core, once stage 2 has removed most of their upward edges.
4. Relay transport, browser, Apps.

Until then, warm build speed comes from the build farm: a warm per-lane target with incremental builds, mold, and debuginfo 0 for test builds.
