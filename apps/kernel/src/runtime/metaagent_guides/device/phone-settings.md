<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Phone and machine settings

Use this when the person asks you to change a setting on the machine a kernel runs on: Wi-Fi,
Bluetooth, mobile data, the SIM, the sound volume, the screen brightness or battery saving, to read its battery,
to check recent calls or notifications, or to look up, add or change a contact. The kernel controls each one through the same Linux service the phone's own shell and apps
use, so what you change shows up in the shell's quick settings too, and the other way around.

For quick access through `chariox.room.run_command` (see `chariox.commands.docs`), use the
contained commands `calls` (`calls history`, `calls read <id>`, `calls status`), `contacts`
(`contacts search <query>`, `contacts list`, `contacts get <id>`, `contacts create`,
`contacts update`, `contacts delete`, `contacts number <number>`, `contacts duplicates`), `notifications` (`notifications list`,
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
| `power` | UPower | `op: "power"`: read the battery, turn battery saving on or off |
| `camera` | PipeWire / libcamera (and flash LEDs) | `op: "camera"` or `camera` room command (`chariox.commands.docs`); Allow/Off switch — if off, tell the person in one sentence, and turn it on with `camera set_access '{"allow":true}'` only after they say yes in this conversation |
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

Before `pair`, ask the person to put the device in pairing mode. Devices that need no code pair
directly with no confirmation card. When the device itself asks for a code, the phone's screen
shows the prompt so the person can confirm or type it there, or you can answer it directly when the
person gave you the code. `pair` and `connect` answer when the device has answered, which can take
more than a minute while a code is confirmed.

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
  phone's sound settings show, `default`, `volume_percent` (0 to 100) and `muted`. On a phone,
  `ringer` gives the ringtone `volume_percent` and `muted`, and `vibration` tells whether
  device-wide vibration is on (`true`) or off (`false`) (or `vibration_error` gives the reason
  when a phone's vibration setting could not be read, leaving the rest of sound state intact).
- `{"op": "sound", "action": "set_volume", "target": "output", "percent": 40}` sets the volume of
  the default output. With `"target": "input"` it sets the level of the default microphone.
- `{"op": "sound", "action": "set_muted", "target": "output", "muted": true}` mutes or unmutes the
  default output or input.
- `{"op": "sound", "action": "set_default", "target": "output", "id": 46}` makes another output or
  input the default one: sound then plays through it, or is recorded from it. Take the `id` from a
  fresh `status`: ids change when a device is plugged in again.
- `{"op": "sound", "action": "set_vibration", "enabled": false}` turns device-wide vibration on or
  off for calls, notifications and touches (through feedbackd's `max-haptic-strength`), and stays
  across restarts and updates. Through `chariox.room.run_command`, run
  `settings sound set_vibration '{"enabled":false}'`.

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
  discharges and `seconds_to_full` while it charges. `battery_saving` tells whether battery
  saving is on.
- `{"op": "power", "action": "set_battery_saving", "enabled": true}`: movement on the screen gets
  simpler, so the battery lasts longer; `false` ends it. It ends by itself when the battery
  charges to 80 percent. Turned on at 80 percent or more, it stays until the next charge passes
  80 percent. At 20 percent the machine asks its person once.

`not_charging` on external power is normal, for example at a charge
limit. A machine with several batteries reports them as one. A desktop or a server answers
`power_no_battery`: that is normal, so say so and do not retry.

## Contacts (`PersonContacts`)

The person's contacts are on each of their machines, with or without a phone's address book. On a phone they are the
same ones its own contacts app, call list and messages show, so a contact you add shows up there too. The request is
`PersonContacts`, with the step in `action`:

```json
{"request": {"PersonContacts": {"command": {"action": "list", "query": "García"}}}}
```

A contact has an `id` and `details`: a `name`, `phones` (each a `number` and, when it has one, a `label` of `mobile`,
`home`, `work` or `other`), `emails` (each an `address` and a `label` of `home`, `work` or `other`), `aliases` (other
names of the person), `note`, `organization`, `photo`, `favorite` and `is_me` for the person's own card. What a
contact does not have is left out.

- `list`: the contacts by name, 50 at most. `total` says how many there are; `limit` (1 to 2000) and `offset` with the
  answer's `next_offset` lead through the rest. `query` keeps the contacts with it in a name, the organization or an
  address, and those whose number it is or is a part of, however it is written.
- `by_number` with `number`: everyone who has this number. Several people can share one.
- `get` with `id`: one contact.
- `create` with `contact`: the details. A contact needs a name, a number or an address.
- `update` with `id`, `was` and `now`: `get` the contact first, send its `details` back as `was`, and the same with
  your change as `now`. Only what differs is changed, so an edit made on another machine meanwhile stays. Without
  `was`, whatever you leave out of `now` is removed.
- `delete` with `id`: removes the contact on every machine and in the phone's own apps. Delete only what the person
  asked you to delete, and say which contact it was.
- `maybe_one`: the pairs that may be the same person. Ask the person about a pair and pass the answer on with
  `answer_maybe_one`, `one`, `other` and `same`; never decide it yourself.
- `preview_import` with `path` or `vcard_text`: what an import of a vCard file would do. `import_vcard` does it and
  returns a `batch_id`; `undo_import` with it takes the import back. A card joins a contact only when both are the
  same person for sure.
- `export_vcard`, for all or with `ids`: the contacts as vCard text. Read on with `offset` while the answer has a
  `next_offset`.

- `book_status`: on a phone, how it stands with the phone's own address book. `take_book_over`
  makes a private copy of it and adds its contacts here, and from then on both are the same. `put_book_back` makes the
  phone's address book as it was before and ends the exchange, and `answer_book_gone` with `deleted` answers
  `many_gone`: many contacts were gone from it at once. Send these three only when the person asks for it.

Contacts are the person's own data. Read and change them for what the person asked, and do not
copy them anywhere else. Write a number the way the person gave it, with its country
code when they gave one. Take ids from `list` or `create`, never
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
| `device_bus_unavailable`, `device_unsupported` | This machine has no system bus, or is not Linux. Not a phone: say so, do not retry. |
| `device_permission_denied` | The machine's setup does not let the kernel's user change this area: NetworkManager and ModemManager need a polkit rule, Bluetooth needs the user in the group BlueZ lets on the system bus (usually `bluetooth`), and brightness needs the user signed in on the screen. Tell the person; do not work around it. |
| `wifi_absent`, `bluetooth_absent`, `mobile_absent` | The machine has no such radio or modem. |
| `sound_absent`, `display_absent` | The machine has no PipeWire sound (or lacks its tools `pw-dump` and `wpctl`, on Debian `pipewire-bin` and `wireplumber`), or no screen backlight. The area's `reason` says which. Normal for a server: say so, do not retry. |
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
| `contacts_not_found` | No contact has that `id`; it may have been deleted on another machine. Read `list` again and use an `id` it shows. |
| `contacts_changed` | The contact changed in the phone's address book since it was read. Read `get` or `list` again and repeat the `update` with the current `was` fields. |
| `contacts_unreadable` | The contacts or the phone's address book could not be read right now. Try once more, then tell the person what the message says; do not report a person as missing. |
| `contacts_invalid` | The contact has no name, phone number or email address, or an entry is blank. The message says which. Send the missing part. |
| `contacts_limit_invalid` | Send a `limit` from 1 to 2000, and a `query` or `offset` to narrow or page the list. |
| `contacts_import_not_found` | Only the latest imports since this machine started can be taken back. Tell the person; delete a contact only if they ask for it. |
| `contacts_absent` | This machine has no phone's address book to add or put back. Contacts work here without one. |
| `contacts_book_not_taken_over` | The phone's address book is by itself already, so there is nothing to put back. |
| `contacts_book_copy_failed`, `contacts_photos_failed`, `contacts_refused` | The phone's address book could not be copied or changed; no contact is lost. Try once more, then tell the person what the message says. |
| `wifi_refused`, `bluetooth_refused`, `mobile_refused`, `sound_refused`, `display_refused` | The service refused for a reason of its own, which is in the kernel's log. Try once more, then tell the person. |
| `wifi_unavailable`, `bluetooth_unavailable`, `mobile_unavailable`, `sound_unavailable`, `display_unavailable`, `power_unavailable`, `contacts_unavailable` | The service does not answer. Try once more, then tell the person. After a `create` that ended this way, read `list` before you add the contact again. |
