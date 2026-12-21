<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Choosing a licence

The platform uses [GNU AGPL version 3 only](LICENSE). The following directories
give you a choice of [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). The
Apache option includes an express patent grant.

| What you use | Directories under the repository root |
| --- | --- |
| Client and wire libraries | `packages/kernel-client`, `packages/domain`, `packages/event-protocol`, `packages/kernel-transport`, `packages/device-interface` |
| App SDKs and package format | `packages/app-sdk`, `packages/app-sdk-js`, `packages/app-sdk-rust`, `packages/app-sdk-c`, `packages/app-sdk-cpp`, `packages/app-sdk-tools`, `packages/app-wit`, `packages/app-package`, `packages/aegs-sdk` |
| Embedded views and examples | `packages/time`, `packages/tool-display`, `packages/transcript-view`, `adapters`, `connector-adapters`, `examples` |

Everything else we write here is AGPL-3.0-only. This includes the kernel,
relay, servers, terminal clients, UI, Electron desktop app, device daemons,
App runtime and workers, first-party Apps (including Store), deployment
scripts, tests and documentation. These rules also apply when a listed
directory is introduced.

The Store client is open source. The .cxapp format and registry protocol
are open for independent implementations. Registry protocol types belong
with the permissive wire libraries. The hosted registry service is
private and lives outside this repository.

[REUSE.toml](REUSE.toml) maps the paths. Check the [third-party notices](THIRD_PARTY_NOTICES.md)
for bundled material. The software licences do not give permission to use
Chariox trademarks to brand a fork. Use a distinct name and identity.
