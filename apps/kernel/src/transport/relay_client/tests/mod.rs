// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(unix)]
mod account_copy;
mod browser_peer_version;
mod client_requests;
mod cloud_presence;
mod cloud_terminal_pairing;
mod direct_signal;
mod fanout_after_renewal;
mod idle_traffic;
mod kernel_protocol;
mod leased_prompt_run_change;
mod leased_prompt_stop;
mod network_path;
mod old_worker_terminals;
mod ordinary_lease_caller;
mod peer_events;
mod peer_machine;
mod peer_transport;
mod registration;
mod remembered_machines;
mod remote_agents;
mod remote_queue;
mod room_terminal_stream;
mod shared_heartbeat;
mod subscriptions;
mod support;
mod terminal_actors;
mod token_rollover;
mod worker_prompt_not_received;
mod worker_steer_receipt_restart;

mod binding_refresh_projection;
mod lease_context_refresh;
mod lease_dir_after_restart;
mod lease_format_after_update;
mod lease_fresh_dir_after_restart;
#[cfg(unix)]
mod lease_hot_reload;
#[cfg(unix)]
mod lease_hot_reload_admission;
#[cfg(unix)]
mod lease_hot_reload_pending;
#[cfg(unix)]
mod lease_hot_reload_unclaimed;
mod lease_without_app_lock;
mod machine_rebind;
mod skills_stale_lease;
