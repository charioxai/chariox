# Phone and machine settings

Use this when the person asks you to change a setting on the machine a kernel runs on: Wi-Fi,
Bluetooth, mobile data, the SIM, the sound volume or the screen brightness, to read its battery,
to check recent calls or notifications, or to look up, add or change a contact in its address
book. The kernel controls each one through the same Linux service the phone's own shell and apps
use, so what you change shows up in the shell's quick settings and in the phone's contacts app
too, and the other way around.

For quick access through `chariox.room.run_command` (see `chariox.commands.docs`), use the
contained commands `calls` (`calls history`, `calls read <id>`, `calls status`), `contacts`
(`contacts search <query>`, `contacts list`, `contacts get <id>`, `contacts create`,
`contacts update`, `contacts delete`), `notifications` (`notifications list`,
`notifications mark_read '{"card_ids":["<id>"]}'`, `notifications dismiss '{"card_ids":["<id>"]}'`, `notifications snooze '{"card_ids":["<id>"]}'`,
`notifications mute`), and `settings` (`settings areas`, `settings power`, `settings sound`,
`settings display`, `settings dnd`). For installed Apps such as Camera, discover and request the
App with `chariox.list_extensions` and `chariox.request_extension`.

What was said in a call is private. Read it only when the person asks about that call. On the phone
itself use the tool `chariox.call.read`: without arguments it reads the last call, or give `who` (a
name or a number) or `day`; when several calls fit you get a list, so ask which one they mean. From
another machine find the call with `calls history '{"kernel":"<phone>"}'` and read it with
`calls read <id> '{"kernel":"<phone>"}'`. A call that you asked for yourself (`chariox.call.request`) you may read
once it ended, without a question of the person: the message about its end names the call. The Room then shows the person "Read the call with …". When no message of theirs started your turn or came into it, the kernel refuses with
`call_text_not_asked`, and `calls history` and `notifications list` show the calls without what was
said. While the phone is locked `calls read` and `calls history` are refused with
`call_text_locked`; tell the person to unlock it. An agent that runs outside Chariox is always refused
with `call_text_only_in_chariox`.

Send one kernel request with `chariox_kernel_request`. The request is `Device`, with a `command`
naming the area in `op` and the step in `action`:

```json
{"request": {"Device": {"command": {"op": "areas"}}}}
```

Add `"kernel": "<name>"` next to `request` to change the settings of another of the person's
kernels, for example their phone while you run on their computer.

Every settings command answers with the state after it, so you rarely need a separate `status`.

## Start with `areas`

`areas` lists every area in a fixed order. Each one is either `available`, with the service behind
it, or `absent`, with the reason. A server has no phone services, and that is normal: tell the
person which service is missing and do not retry. Off Linux every area is absent.

| Area | Service | Commands |
|---|---|---|
| `network` | NetworkManager | `op: "wifi"` |
| `bluetooth` | BlueZ | `op: "bluetooth"` |
| `modem` | ModemManager | `op: "mobile"` |
| `sound` | PipeWire, with its tools `pw-dump` and `wpctl` | `op: "sound"` |
| `display` | the kernel backlight, through logind | `op: "display"` |
| `power` | UPower | `op: "power"`, read only |
| `camera` | PipeWire / libcamera (and flash LEDs) | `op: "camera"` or `camera` room command (`chariox.commands.docs`) |
| `contacts` | the phone's address book (evolution-data-server) | `op: "contacts"` |
| `airplane` | NetworkManager and BlueZ | `op: "airplane"` |
| `notifications` | Chariox | `op: "notifications"` |
| `lock` | Chariox PIN & shell lock | `op: "lock"` (`status` and `lock` only for agents) |

## Screen lock (`op: "lock"`)

- `{"op": "lock", "action": "status"}`: whether a PIN is set (`pin_configured`), whether the device
  is currently locked (`locked`, `chariox_locked`, `shell_locked`), `screen_blanked`, and the
  `auto_lock_secs` timeout.
- `{"op": "lock", "action": "lock"}`: locks the device immediately (requires a configured PIN or a
  running desktop shell lock).

Agents may read lock status and lock the device, and can never unlock it or change/clear the PIN
(`unlock`, `set_pin`, and `clear_pin` are human-only).

## Airplane mode and Do not disturb

Use `status` for either area. Airplane mode reports `enabled` and the actual radio switches
`wifi`, `mobile` and `bluetooth`. Send `set_enabled` with `enabled: true` to turn them off.
This can disconnect you from the machine. Turning airplane mode off restores the previous switches.

For notifications, send `set_do_not_disturb` with `enabled: true` or `false`. While
`do_not_disturb` is true, new cards stay in the Inbox without a shell banner or sound.

## Wi-Fi (`op: "wifi"`)

Discover `chariox.device.wifi`. Use `{"kernel":"phone","action":"status"}` to see the radio,
networks by signal strength, security, connected and saved state. Omit `kernel` for this
machine. Use `scan` and then `status` for a fresh list. Use `set_enabled` with `enabled`
to change the radio. A network change can interrupt the connection. Check status after
reconnecting before repeating a change.

For a join use `{"kernel":"phone","action":"connect","ssid":"Home"}` with the scanned
name. The machine uses its saved profile or a matching Wi-Fi password from its own Vault.
If needed, the owner gets a private card for that network. Never request a password in
chat or put one in an action. Pass `password_ref` only for an entry bound to that exact
SSID. A successful answer means the machine joined. To remove the network profile use
`forget` with its `ssid`. This preserves the Vault entry.

## Bluetooth (`op: "bluetooth"`)

- `{"op": "bluetooth", "action": "status"}`: whether Bluetooth is on (`enabled`), whether it is
  looking for devices (`discovering`), and the devices: connected ones first, then paired ones,
  then by name. Each has an `address`, a `name`, a `kind` and, when the device reports one, a
  `battery_percent`. Devices in range that never told their name are left out until paired.
- `{"op": "bluetooth", "action": "set_enabled", "enabled": true}` turns Bluetooth on or off. On
  also lifts the block the phone's own switch sets.
- `{"op": "bluetooth", "action": "set_discovering", "on": true}` starts a scan that keeps running
  after the request returns. New devices appear in `status` within seconds. The scan ends by itself
  after two minutes; send `on: false` as soon as the person has found their device.
- `pair`, `connect`, `disconnect` and `forget` each take the device's `address` as `status` shows
  it, for example `{"op": "bluetooth", "action": "pair", "address": "AA:BB:CC:DD:EE:FF"}`.

Before `pair`, ask the person to put the device in pairing mode. When the device asks for a code,
the phone's screen shows the prompt: the person confirms or types the code there. `pair` and
`connect` answer when the device has answered, which can take more than a minute while the person
confirms.

## Mobile data and SIM (`op: "mobile"`)

- `{"op": "mobile", "action": "status"}`: the SIM (`sim.state` is `ready`, `missing`,
  `pin_required`, `puk_required` or `carrier_locked`; the locked states tell `retries_left` when
  the modem does), the `operator`, the `registration` (`home`, `roaming`, `searching`, `denied` or
  `none`), the `access_technology` (`2g` to `5g`), `signal_percent`, and the data switches
  `data_enabled`, `data_connected` and `data_roaming_allowed`.
- `{"op": "mobile", "action": "set_data_enabled", "on": true}` turns mobile data on or off. The
  setting stays across restarts. Off never turns the modem off: calls and SMS keep working.
- `{"op": "mobile", "action": "set_data_roaming", "allowed": false}` allows or forbids mobile data
  on another carrier's network. Roaming can cost the person money: turn it on only when they ask.
- `{"op": "mobile", "action": "unlock_sim", "pin": "..."}` unlocks a SIM in `pin_required` with
  the person's PIN.
- `{"op": "mobile", "action": "unlock_sim_puk", "puk": "...", "new_pin": "..."}` unblocks a SIM in
  `puk_required` with the carrier's 8-digit PUK and sets a new 4-to-8-digit PIN.

The PIN and PUK are the person's. Ask them for the code and send exactly what they give you; never
guess and never try a default such as 0000 or 1234. A SIM allows only a few wrong PIN tries
(`retries_left`) before it blocks itself and requires its PUK, and a limited number of wrong PUK
tries before it is permanently blocked. After `sim_pin_wrong` or `sim_puk_wrong`, tell the person
how many tries are left and ask again; do not resend the same code.

## Sound (`op: "sound"`)

- `{"op": "sound", "action": "status"}`: the `outputs` (speakers and headphones) and the `inputs`
  (microphones), each list with its default device first. Each device has an `id`, the `name` the
  phone's sound settings show, `default`, `volume_percent` (0 to 100) and `muted`.
- `{"op": "sound", "action": "set_volume", "target": "output", "percent": 40}` sets the volume of
  the default output. With `"target": "input"` it sets the level of the default microphone.
- `{"op": "sound", "action": "set_muted", "target": "output", "muted": true}` mutes or unmutes the
  default output or input.
- `{"op": "sound", "action": "set_default", "target": "output", "id": 46}` makes another output or
  input the default one: sound then plays through it, or is recorded from it. Take the `id` from a
  fresh `status`: ids change when a device is plugged in again.

Volume and mute always go to the default device of the `target`. To change another device, make it
the default first. They are two switches: raising the volume of a muted output leaves it muted, so
read `muted` in the answer and unmute when the person wants to hear something. This is the device's
volume, the one the phone's volume keys change; one app's own volume is not set from here.

## Screen brightness (`op: "display"`)

- `{"op": "display", "action": "status"}`: `brightness_percent`, the brightness of the machine's own
  screen from 0 to 100.
- `{"op": "display", "action": "set_brightness", "percent": 50}` sets it, from 1 to 100. 0 is
  refused, because a black screen strands the person in front of it: for "as dark as possible"
  send 1.

Reading always works. Setting works while the kernel's user is signed in on the screen. With the
screen off, some phones keep the new value for when the screen comes back on and the command
answers as usual; others answer `display_screen_off`. Only a built-in screen has a backlight: the
brightness of an external monitor is set on the monitor. When the phone adjusts its brightness to
the light around it, it may change your value again; tell the person instead of setting it over
and over.

## Battery (`op: "power"`)

- `{"op": "power", "action": "status"}`: `battery_percent`, `state` (`charging`, `discharging`,
  `full`, `not_charging` or `unknown`), `on_external_power`, `warning` (`none`, `low`, `critical`
  or `shutdown_imminent`) and, when the machine can estimate them, `seconds_to_empty` while it
  discharges and `seconds_to_full` while it charges.

The battery is read only. `not_charging` on external power is normal, for example at a charge
limit. A machine with several batteries reports them as one. A desktop or a server answers
`power_no_battery`: that is normal, so say so and do not retry.

## Contacts (`op: "contacts"`)

The address book is the one the phone's own apps use: a contact you add shows up in the phone's
contacts app, in its call list and in its messages, and you see every contact the person saved
there. Each contact has an `id`, a `name`, `phones` (each a `number` and, when it has one, a
`label`: `mobile`, `home`, `work` or `other`) and `emails` (each an `address` and, when it has one,
a `label`: `home`, `work` or `other`).

- `{"op": "contacts", "action": "list"}`: the contacts sorted by name, 50 at most. `total` says how
  many there are: when `next_offset` is present, send `"offset": <next_offset>` for the next page,
  narrow the list with a `query`, or raise `limit` (1 to 2000).
- `{"op": "contacts", "action": "list", "query": "García"}` keeps the contacts whose name,
  organization or email address contains the text, whatever its capitals. A `query` that is a phone
  number, or a part of one, finds the contacts with that number however it was saved: spaces, dashes
  and brackets do not count, and `5550101` finds `+1 555 0101`. To learn who called or wrote,
  send the number exactly as you got it.
- `{"op": "contacts", "action": "get", "id": "..."}`: one contact, with its `note`, `organization`,
  `favorite`, `is_me` and inline `photo_data_url` when it has them.
- `{"op": "contacts", "action": "create", "name": "Ana García", "phones": [{"number": "+34 612 345
  678", "label": "mobile"}], "emails": []}` adds a contact and answers with it and its new `id`.
  `phones` and `emails` are always sent, empty when there are none; `note`, `organization`,
  `favorite` and `is_me` are optional. A contact needs a name, a phone number or an email address.
- `{"op": "contacts", "action": "update", "id": "...", "name": ..., "phones": [...], "emails":
  [...]}` replaces all of these fields at once: a phone, an email, the `note` or the `organization`
  you leave out is removed. So `get` the contact first, change what the person asked for, and send
  everything else back as you read it. The contact's photo, addresses, birthday and whatever else
  the phone's apps keep about it stay untouched.
- `{"op": "contacts", "action": "delete", "id": "..."}` removes the contact for good, from the
  phone's own apps too. Delete only what the person asked you to delete, and say which contact it
  was.
- `{"op": "contacts", "action": "preview_import", "path": "/path/to/contacts.vcf"}` (or
  `"vcard_text": "..."`): dry-run preview of importing a vCard 2.1/3.0/4.0 file without changing the
  address book.
- `{"op": "contacts", "action": "import_vcard", "path": "/path/to/contacts.vcf"}` (or
  `"vcard_text": "..."`): imports vCard contacts, merging duplicates by phone or email, and returns
  a `batch_id` that `{"op": "contacts", "action": "undo_import", "batch_id": "..."}` can revert once.
- `{"op": "contacts", "action": "export_vcard"}` (or with `"ids": [...]`): exports contacts as vCard
  text.

Contacts are the person's own data. Read and change them for what the person asked, and do not
copy the address book anywhere else. Write a number the way the person gave it, with its country
code when they gave one. Ids come from the address book: take them from `list` or `create`, never
make one up.

## Events (battery, SIM, network, Bluetooth)

A machine with these services has one notification source, "Device events". Find it with
`chariox.notification_sources` and follow it with `chariox.notification_subscribe`; never read a
`status` again and again to wait for a change. Pick one event with the source's option `event`,
or leave `options` out to hear all of them:

```json
{"source": {"workflow": {"source_id": "<from the list>"}},
 "prompt": "Miguel asked: tell me when the phone needs its charger.",
 "options": [{"name": "event", "value": "battery_low"}]}
```

| `event` | When |
| --- | --- |
| `battery_low`, `battery_full` | The battery warns that it is low; it is fully charged. |
| `sim_missing`, `sim_pin_required`, `sim_ready` | The SIM is gone, waits for its PIN, or works. |
| `mobile_network_lost`, `mobile_network_regained` | The modem leaves or joins a mobile network. |
| `connectivity_lost`, `connectivity_regained` | The machine loses or regains the internet, over any connection. |
| `bluetooth_connected`, `bluetooth_disconnected` | A Bluetooth device connects or disconnects; the message names it. |

A change is an event once it has held for five seconds, so a connection that drops for a moment
says nothing, and what is so when the kernel starts is not an event. A low battery and a SIM that
waits for its PIN are also in the person's Inbox for as long as they last: do not notify the
person about them again.

## When a request is refused

Every refusal has a `code` and a message saying what to do next. Pass the message on in your own
words, or take the step it names when it is yours to take, such as turning the radio on. Never
show the person the code alone.

| Code | Meaning and next step |
|---|---|
| `device_bus_unavailable`, `device_unsupported` | This machine has no system bus (for contacts: no session bus), or is not Linux. Not a phone: say so, do not retry. |
| `device_permission_denied` | The machine's setup does not let the kernel's user change this area. The message says what to allow. Tell the person; do not work around it. |
| `wifi_absent`, `bluetooth_absent`, `mobile_absent` | The machine has no such radio or modem. |
| `sound_absent`, `display_absent` | The machine has no PipeWire sound (or lacks its tools `pw-dump` and `wpctl`), or no screen backlight. The message says which. Normal for a server: say so, do not retry. |
| `power_no_battery` | The machine has no battery, which is normal for a desktop or a server. Say so, do not retry. |
| `wifi_off`, `bluetooth_off` | Turn it on with `set_enabled`, then repeat the command. |
| `wifi_network_not_in_range` | `scan`, read `status`, and ask the person to move closer if it is still missing. |
| `wifi_network_ambiguous` | Several scanned names differ only by case. Ask the person to check which networks are in range and scan again. |
| `wifi_network_changed` | Read status and check the target again. The network changed while the password card was open. |
| `wifi_vault_locked` | Ask the person to unlock the Vault before retrying. |
| `wifi_network_not_saved` | Nothing to forget. |
| `wifi_password_ambiguous` | Ask the owner to select a matching entry in Wi-Fi settings. |
| `wifi_password_required` | Use a `password_ref` bound to this network in the Vault. |
| `wifi_password_wrong` | Offer a correction with `request_password: true` in a new join. Keep the chosen `password_ref` if supplied. Never try another entry automatically. |
| `wifi_password_not_needed` | The network is open. Omit `password_ref`. |
| `wifi_security_unsupported` | WEP or enterprise: the message says which. Not joinable from here. |
| `wifi_join_failed`, `wifi_join_timeout` | The network did not let the phone on. Ask the person to move closer, then try once more. |
| `bluetooth_blocked` | A switch outside Chariox keeps Bluetooth off (the phone's radio switch, airplane mode or a hardware switch). The message says which; the person turns it on. |
| `bluetooth_device_unknown` | Start a scan with `set_discovering`, read `status`, and use an `address` it shows. |
| `bluetooth_device_unreachable` | The device is off or too far. Ask the person to turn it on and bring it closer. |
| `bluetooth_pairing_failed` | The device or the person refused, or the codes differed. Ask the person to check the code on both, then `pair` again. |
| `bluetooth_pairing_timeout` | Nobody confirmed in time. Ask the person to put the device in pairing mode and confirm on the phone's screen, then `pair` again. |
| `sim_missing` | No SIM card is in the phone. |
| `sim_pin_required` | Ask the person for the SIM PIN and send `unlock_sim`. |
| `sim_pin_invalid` | A PIN is 4 to 8 digits; nothing was sent to the SIM. Ask again. |
| `sim_pin_wrong` | One try is used. Tell the person how many are left and ask again. |
| `sim_puk_required` | Ask the person for their carrier's 8-digit PUK and a new PIN, then send `unlock_sim_puk`. |
| `sim_puk_invalid` | A PUK is 8 digits; nothing was sent to the SIM. Ask again. |
| `sim_puk_wrong` | One PUK try is used. Tell the person how many are left and ask again. |
| `sim_puk_blocked`, `sim_carrier_locked` | Only the carrier can help: the message says what to ask for. |
| `mobile_data_unavailable` | NetworkManager has not taken up the modem yet. Try again in a moment. |
| `sound_volume_invalid`, `display_brightness_invalid` | Send a percent in range: 0 to 100 for volume, 1 to 100 for brightness. |
| `sound_no_device` | No output or input of that kind is connected. Ask the person to connect one. |
| `sound_device_unknown` | Read the sound `status` and use an `id` from the list of that `target`. |
| `sound_target_unsupported` | Ringer volume has no selectable device (choose `output` or `input` for `set_default`), or this machine has no ringtone service. |
| `display_screen_off` | The screen is off, and this screen takes no brightness while off. Ask the person to turn the screen on, then repeat the command. |
| `display_no_session` | The kernel's user is not signed in on the machine's screen. Ask the person to sign in on the phone screen, then repeat the command. |
| `contacts_absent` | The machine has no address book: evolution-data-server is not installed, or has no address book of its own yet. The message says which. Normal for a server: say so, do not retry. |
| `contacts_not_found` | No contact has that `id`; it may have been deleted on the phone. Read `list` again and use an `id` it shows. |
| `contacts_invalid` | The contact has no name, phone number or email address, or an entry is blank. The message says which. Send the missing part. |
| `contacts_limit_invalid` | Send a `limit` from 1 to 2000, and a `query` or `offset` to narrow or page the list. |
| `wifi_refused`, `bluetooth_refused`, `mobile_refused`, `sound_refused`, `display_refused`, `contacts_refused` | The service refused for a reason of its own, which is in the kernel's log. Try once more, then tell the person. |
| `wifi_unavailable`, `bluetooth_unavailable`, `mobile_unavailable`, `sound_unavailable`, `display_unavailable`, `power_unavailable`, `contacts_unavailable` | The service does not answer. Try once more, then tell the person. After a `create` that ended this way, read `list` before you add the contact again. |
