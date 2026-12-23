# Device settings on the selected machine

## Wi-Fi

“Connect to this Wi-Fi” targets the machine selected in Settings or named by the
owner’s agent. Its kernel owns the request, Vault interaction and NetworkManager
connection. Both clients use the existing `Device` service. Settings follows
`device_areas` and `device_area { area: "network" }` on that machine. On a
machine switch, clear the previous view and keep any pending operation bound to
its original machine. Show offline or unavailable instead of switching targets.

### One contract

The on-demand agent action `chariox.device.wifi` takes `{ kernel, action, ... }`.
The assistant uses the same action. Reject unknown fields. Route through existing owner access and
machine selection, then send the same request as Settings > Wi-Fi.

```json
{"kernel":"phone","action":"connect","ssid":"Home"}
```

```json
{"Device":{"command":{"op":"wifi","action":"connect","ssid":"Home"}}}
```

| Action | Inputs and result |
| --- | --- |
| `status` | Read `enabled`, `radio_available` and `networks[]`. Each has `ssid`, `strength` (%), `security` (open, password, enterprise), `connected` and `saved`. |
| `scan` | Request a fresh list. Follow the network feed or read status after the scan. |
| `connect` | `ssid`, optional scan `selection_id`, optional `password_ref` (opaque credential ID). For correction, keep the selected ID and add `request_password: true`. Report success only when NetworkManager confirms the connection. |
| `forget` | `ssid`. Remove the machine’s saved profile. Keep the Vault entry. |
| `set_enabled` | Preserve the existing radio switch with `enabled`. |

Return `Device { result: { op: "wifi", wifi: … } }` or an actionable refusal.
After a link change, read status on reconnect before retrying a change.

### Joining a secured network

1. Resolve the scanned name first. Use the exact SSID from the list. Ask for
   selection on ambiguity. A near match is a suggestion only. Open and saved
   connections need no Vault access unless replacing a saved password.
   Report unsupported enterprise setup before requesting a password.
2. For a personal network needing a password, use the supplied ID or the single
   matching Password entry in **that machine’s** owner Vault. Validate its
   declared use `{ kind: "wifi", ssid }` against the exact scanned name. Reject
   unrelated entries. If several match, let the owner select by label.
3. With no ID and no matching entry, either client initiates a shared, masked
   owner secret card naming the machine and SSID. It explains that the Vault saves the entry
   for this network. The owner types there and the same join resumes once.
   Recheck the selected network and saved profile after an answer. If either
   changed, stop and show the current state before trying again.
   Cancellation or expiry ends the request without joining. A locked Vault
   returns `wifi_vault_locked`. Offer Unlock on that machine, then retry Join.
4. Only the target kernel resolves the ID and passes the value to NetworkManager
   over local D-Bus. Remove browser reveal and reject inline `password`. No
   password in agent inputs, responses, history, receipts, logs or peer requests.
   On rejection, offer correction through the card and preserve the previous
   working profile. Never cycle through credentials.

### Offline phone startup

The startup renderer and Settings share the Wi-Fi panel model in
`packages/kernel-client/src/wifi-panel.ts`. On the phone, a downward swipe
opens it immediately. Wi-Fi also appears beside Retry after the startup delay.
The kiosk uses a private pipe to the installed terminal client, which accepts
only one live local machine and sends the same Device requests. When a join
will ask for a password (a new protected network and an open Vault that holds
none for it, or Update password), the field opens at once and the join prepares
behind it. The password
travels only as an answer to that selection’s Vault card. The kiosk keeps
no credentials and exposes no web listener. On a new phone, the owner can
create the local Vault by confirming a passphrase. The usual HTTPS check continues
in the background and waits for masked entry to finish before handing over
keyboard focus.

### Next settings

Extend the same selected-machine experience and on-demand actions in order
through Bluetooth, airplane mode, brightness and sound, then mobile data.
Reuse each existing device service and its state feed.

### Wi-Fi credential regression tests

The change in 72b6a83020, `apps/kernel/src/local/api/types/device.rs:148–168`, makes a typed password invalid at deserialization. The join accepts an opaque ID and an owner prompt flag. The selection ID in 990ca7e209, lines 163–166 of the same file, identifies the scanned network choice. The correction change in bd70a779ed, `apps/kernel/src/runtime/state/device_runtime.rs:61–95`, narrows an explicit update to one exact ID, Wi-Fi binding and secret kind.

| Kernel test | Previous assertion | Current assertion | Protection |
| --- | --- | --- | --- |
| `runtime/command.rs` · `redacts_typed_wifi_passwords` → `wifi_join_records_only_the_vault_reference` | Device and SSID survived. A typed password became a redaction marker and the payload excluded the original text. | Device and SSID survive. Only the ID is recorded and there is no password field. `wifi_vault_join_rejects_plain_passwords_and_takes_only_a_handle` rejects the old request before recording. | Stricter |
| `runtime_transport/command_cache/tests.rs` · `a_typed_wifi_password_or_sim_pin_never_enters_the_persisted_fingerprint` | Two passwords hashed identically. Different networks and SIM operations hashed differently. | Both plaintext inputs fail before hashing and neither appears in the error. Changing the ID or SSID changes the hash. SIM PIN equality, operation separation and receipt checks remain. | Stricter for Wi-Fi, same for SIM |
| `transport/runtime_tools/wifi.rs` · `wifi_action_targets_only_one_machine_with_a_typed_device_request` | ID plus correction was invalid. Inline passwords and multiple machines were refused. | An explicit correction carries both fields. Blank IDs, inline passwords even alongside a correction, and multiple machines fail. `wifi_agent_join_requires_the_owner_and_never_tries_an_ambiguous_entry` checks missing, mismatched and changed entries, cancellation and successful correction without creating an entry. | Same secret boundary, stricter target checks |
