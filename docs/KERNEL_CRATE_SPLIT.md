# Kernel crate split

`chariox-kernel` is one crate of about 1.56M lines (1.01M in production files, 552K in test files). Every edit recompiles all of it, and a first build peaks near 29 GB. Splitting it into crates only helps when the crate you edit is small and few crates sit above it.

## Where a rebuild's time goes (rustc -Ztime-passes, kernel lib test crate, b3, 2026-12-02)

- After a one-function edit, an incremental rebuild takes 98 s. Of that, 36 s goes to writing the incremental dep graph and result cache, 13.5 s to macro expansion, 11 s to symbol partitioning, about 9 s each to type checking, coherence and the monomorphization walk, and only 22 s to codegen. Almost all of it scales with the size of the crate, not with the edit. A crate a tenth the size rebuilds in about a tenth of the time.
- A non-incremental build takes 404 s and peaks at 31 GB: codegen 135 s, borrow checking 116 s, type checking 99 s, monomorphization 63 s, LLVM 58 s, coherence 47 s.
- The parallel front end (`-Zthreads=8` on the kernel crate) raised the peak to 34.5 GB and made no build faster, so the farm does not use it.

## What the module graph says (2026-12-06, at b348735472)

`scripts/kernel-crate-split/` builds the graph from `crate::`, `super::`, `self::`, relative and workspace-crate `use` paths, inline paths, macro token streams and `#[serde(...)]` path attributes: `modgraph.py` (crate roots from the Cargo targets), then `edges.py` (which invokes the standalone `syn` AST scanner in `scripts/kernel-crate-split/syn-edges/`), then `layers.py` (cycles) or `cut.py` (what a candidate crate needs from above). Fixture tests: `python3 -m unittest scripts/kernel-crate-split/test_edges.py`. All counts below are raw observed counts from the `syn`-parsed graph (see Known limits below).

- 1.39M of the 1.56M lines (1,137 of 1,352 module nodes, 89% of total lines) form one strongly connected component, even at second-level modules (`runtime::state::x`, `provider::x`). Ignoring test code changes nothing: `runtime`, `provider`, `transport`, `app`, `durable_state`, `local`, `managed_context` and `session` all reference each other.
- `runtime::state` (498K lines) is built around one type. `KernelRuntimeState` has 502 `impl` blocks in 460 files. An inherent impl must live in its type's crate, so this module cannot be cut along file lines.
- A bottom crate needs items moved down from above. With `session`, `config`, `error`, `history`, `secret`, `skill`, `agent` and `workflow_code` (108K lines, 7% of the crate), 158 product items and 78 test items reach up into `local`, `transport`, `durable_state`, `provider` and `runtime`. Fourteen small leaf services (`extension`, `mcp`, `script`, `connector`, `credential`, `attachment`, `audit_log`, `logging`, `prompt_notes`, `dictation`, `person_doc`, `agent_move`, `agent_file_copy`, `workspace_live_sync_ignore`, 15.7K lines) still reference 81 product items and 37 test items outside that set. A bottom crate makes builds faster only in proportion to its share.
- The provider adapters (Claude, Codex, OpenCode, Antigravity: 58.8K lines) define no inherent impls on core types. The core references 148 distinct names in them (156 file-level production references), mostly from `provider::{run_actor, service, registry}`, `runtime::state`, `local::provider_requests` and `app`. The registry's `AgentEndpointAdapter` trait covers only connect, park, resume and terminate.
- The native display worker has one upward edge, and only the binary uses it.
- `local::api::types` (the protocol types, 15.2K lines) holds 1,032 of the kernel's 2,737 serde derives. Derives are expanded again on every build of their crate, so a protocol crate takes far more than 1% of the per-build work out of the kernel. It references 176 product items from `managed_context`, `durable_state`, `runtime`, `skill`, `transport`, `slice`, `session` and others, and those must move down with it.

## Known limits of the graph script

The scripts are a planning tool and nothing in the product depends on them. `edges.py` parses every Rust source file with `syn::parse_file` (`scripts/kernel-crate-split/syn-edges/`), so comments, raw strings, nested `#[cfg(test)]` / `#[cfg(all(..., test, ...))]` scopes, const-generic expressions, `#[serde(...)]` path attributes, inline modules and workspace crate re-exports are handled by the Rust grammar rather than regular expressions.

Because the scanner operates on syntax alone (no type checker or full macro expander), its counts are observed syntactic counts rather than a compiler-resolved call graph. It does not see:
- method calls or trait-impl lookups without an explicit module path (no type resolution);
- paths synthesized by `macro_rules!`, procedural macros other than `#[serde(...)]` path attributes, or `include!`.

The architectural conclusions do not depend on resolving those remaining references: line counts come directly from the source files, and the observed syntactic graph already places 1,137 of 1,352 modules (89% of the lines) in a single strongly connected component — adding type-resolved or macro-expanded edges can only add edges, never shrink a cycle.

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
