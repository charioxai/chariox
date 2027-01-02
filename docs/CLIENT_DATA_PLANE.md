<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Shared client data

The machine owns its data. Each window reads through the same resource registry. A resource declares how to validate a reply, merge it with an earlier value and refresh it. The client can keep a remembered value visible while it reconnects.

A cache marked `memory` lasts only for this session. A cache marked `persist` can write the sanitized value to local storage within the resource's size and count limits. The registry tests check every decoder against a valid reply with extra sensitive fields and against invalid input.

The composition root supplies the directory and any service-specific resources. A directory scope does not require an account. Store catalog and detail reads go to the selected machine.

## Resource inventory

The feed column names the subscription that supplies new data. A dash means the resource uses the revision source without a dedicated feed.

| Resource | Scope | Cache | Revision source | Feed | Windows |
| --- | --- | --- | --- | --- | --- |
| `accounts` | kernel | persist | kernel-feed | provider_accounts | settings |
| `accounts.copies` | kernel | memory | kernel-feed | provider_account_copies | settings |
| `accounts.removals` | kernel | memory | kernel-feed | provider_account_removals | settings |
| `agents.assistant_tool_loading` | kernel | persist | kernel-poll | — | settings |
| `agents.offload_without_asking` | kernel | persist | kernel-poll | — | settings |
| `agents.room_agent_tool_loading` | kernel | persist | kernel-poll | — | settings |
| `agent.instructions` | room | memory | kernel-request | — | room |
| `agents.search` | kernel | memory | kernel-request | — | agents-panel |
| `agents.usage_limit_resume` | kernel | persist | kernel-poll | — | settings |
| `app.agent_exceptions` | kernel | memory | kernel-request | — | settings |
| `app.agent_permissions` | kernel | memory | kernel-request | — | settings |
| `app.dev_mode` | room | persist | kernel-request | — | app-view |
| `app.folder_grants` | kernel | persist | kernel-request | — | app-view |
| `browser.video_codec` | kernel | persist | kernel-poll | — | settings |
| `component_updates` | kernel | persist | kernel-request | — | sidebar, settings |
| `contacts.list` | kernel | memory | kernel-feed | person_contacts | contacts, phone, messages |
| `device.airplane` | kernel | memory | kernel-feed | device_area | settings |
| `device.areas` | kernel | persist | kernel-feed | device_areas | settings |
| `device.bluetooth` | kernel | memory | kernel-feed | device_area | settings |
| `device.location` | kernel | memory | kernel-feed | device_area | settings |
| `device.camera` | kernel | memory | kernel-feed | device_area | settings, app-view |
| `device.display` | kernel | memory | kernel-feed | device_area | settings |
| `device.lock` | kernel | memory | kernel-feed | device_area | settings |
| `device.mobile` | kernel | memory | kernel-feed | device_area | settings |
| `device.notifications` | kernel | memory | kernel-feed | device_area | settings |
| `device.power` | kernel | memory | kernel-feed | device_area | settings |
| `device.sound` | kernel | memory | kernel-feed | device_area | settings |
| `device.wifi` | kernel | memory | kernel-feed | device_area | settings |
| `files.existence` | kernel | memory | kernel-poll | — | room |
| `files.file` | kernel | persist | kernel-feed | file_changes | files, room |
| `files.folder` | kernel | persist | kernel-feed | file_changes | files, room |
| `files.folder_syncs` | kernel | persist | kernel-feed | folder_syncs | files, room |
| `files.home` | kernel | persist | kernel-poll | — | files, room |
| `files.transfers` | kernel | persist | kernel-poll | — | files, room |
| `kernel_access.grants` | kernel | memory | kernel-poll | — | settings |
| `kernel.addresses` | kernel | memory | kernel-request | — | settings |
| `kernel.app_installations` | kernel | memory | kernel-feed | app_installations | app-view, settings |
| `kernel.apps` | kernel | persist | kernel-feed | app_installations | sidebar |
| `kernel.slices` | kernel | persist | kernel-request | — | settings, room |
| `kernel.store.app` | kernel | persist | kernel-request | — | store |
| `kernel.store.catalog` | kernel | persist | kernel-request | — | store |
| `kernel.terminals` | kernel | persist | kernel-poll | — | terminal |
| `kernels` | cloud | persist | cloud-directory | — | sidebar, new-room, machine-chip, assistants |
| `launch.catalog` | kernel | persist | kernel-feed | provider_catalog | new-room |
| `machine.room_resources` | room | memory | kernel-feed | machine_room_resources | machines |
| `messages.agent_texts` | kernel | memory | kernel-feed | agent_texts | settings |
| `messages.status` | kernel | memory | kernel-feed | messages | messages |
| `messages.thread` | kernel | memory | kernel-request | — | messages |
| `messages.threads` | kernel | memory | kernel-request | — | messages |
| `notification.sources` | kernel | memory | kernel-poll | — | notifications |
| `owner_view` | kernel | memory | kernel-feed | owner_view | sidebar |
| `pending_kernel_removals` | cloud | memory | cloud-directory | — | settings, machines |
| `person_doc` | person | persist | client-copy | person_doc | settings |
| `person_contacts` | kernel | memory | kernel-feed | person_contacts | contacts, phone, messages |
| `person_inbox` | kernel | persist | kernel-feed | person_inbox | notifications, sidebar |
| `person_subscriptions` | kernel | persist | kernel-poll | — | notifications |
| `phone.history` | kernel | memory | kernel-feed | room_list | phone |
| `phone.status` | kernel | memory | kernel-feed | calls | phone |
| `project.environment` | kernel | persist | kernel-poll | — | environment |
| `room_list` | kernel | persist | kernel-feed | room_list | sidebar, project, room, new-room |
| `room.apps` | room | persist | kernel-feed | app_installations | room |
| `room.collaborators` | room | memory | kernel-request | — | sidebar |
| `room.extensions` | room | memory | kernel-request | — | room, workflow |
| `room.finished_work` | room | memory | kernel-request | — | room |
| `rooms.archived` | kernel | memory | kernel-feed | archived_rooms | settings |
| `room.remote_jobs` | room | persist | kernel-poll | — | room |
| `room.view` | room | persist | session-events | room_view | room |
| `room.workflows` | room | persist | session-events | room_view | workflow, room |
| `skills.catalog` | kernel | persist | kernel-poll | — | skills |
| `vault.entries` | kernel | persist | kernel-feed | vault_entries | vault |
| `vault.status` | kernel | persist | kernel-feed | vault_status | vault, settings |
