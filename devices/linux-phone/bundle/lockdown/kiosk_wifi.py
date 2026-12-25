# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Render the Wi-Fi panel from the local terminal client, without a web origin."""
import json
from pathlib import Path

from gi.repository import Gdk, Gio, GLib, Gtk, Pango


class Client:
    """One bounded operation. The only two-way exchange is a pending owner card."""
    def __init__(self, request, receive):
        self.receive = receive
        self.process = Gio.Subprocess.new(
            [str(Path.home() / ".local/bin/chariox"), "--kiosk-wifi"],
            Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE |
            Gio.SubprocessFlags.STDERR_SILENCE)
        self.stream = Gio.DataInputStream.new(self.process.get_stdout_pipe())
        self.timeout = GLib.timeout_add_seconds(135 if request["action"] == "connect" else 20,
                                                self.expired)
        self.send(request)
        self.read()

    def send(self, value):
        try:
            self.process.get_stdin_pipe().write_all_async(
                (json.dumps(value) + "\n").encode(), GLib.PRIORITY_DEFAULT, None, self.sent)
        except GLib.Error:
            self.finish({"state": "unavailable"})

    def sent(self, pipe, result):
        try:
            pipe.write_all_finish(result)
        except GLib.Error:
            if self.receive:
                self.finish({"state": "unavailable"})

    def read(self):
        self.stream.read_line_async(GLib.PRIORITY_DEFAULT, None, self.line)

    def line(self, stream, result):
        if not self.receive:
            return
        try:
            line, _ = stream.read_line_finish_utf8(result)
            reply = json.loads(line or "{}")
            if reply.get("state") == "password":
                self.receive(reply)
                self.read()
                return
        except (ValueError, GLib.Error):
            reply = {}
        self.finish(reply)

    def finish(self, reply):
        receive = self.receive
        self.close()
        if receive:
            receive(reply)

    def expired(self):
        self.timeout = None
        self.process.force_exit()
        self.finish({"state": "unavailable"})
        return False

    def close(self):
        self.receive = None
        if self.timeout:
            GLib.source_remove(self.timeout)
            self.timeout = None
        # EOF also declines a card that appears during browser handover.
        self.process.get_stdin_pipe().close()


class WifiPanel(Gtk.ScrolledWindow):
    def __init__(self, leave, joined):
        super().__init__(vexpand=True, hexpand=True)
        self.set_name("wifi")
        self.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, margin=18)
        self.add(self.body)
        self.leave, self.joined = leave, joined
        self.client = self.refresh = self.entry = self.typed = None
        self.asked = False
        self.order = []
        self.back = leave
        self.connect("destroy", self.dispose)

    def dispose(self, *_):
        if self.client:
            self.client.close()
            self.client = None
        self.typed = None
        self.asked = False
        if self.refresh:
            GLib.source_remove(self.refresh)
            self.refresh = None
        if self.entry:
            self.entry.set_text("")
            self.entry = None

    def key(self, event):
        if event.keyval == Gdk.KEY_Escape:
            self.back()
            return True
        return False

    def clear(self, back=None):
        self.back = back or self.leave
        if self.entry:
            self.entry.set_text("")
            self.entry = None
        for child in self.body.get_children():
            child.destroy()
        self.get_vadjustment().set_value(0)

    def label(self, text):
        self.body.add(Gtk.Label(label=text, xalign=0, wrap=True,
                                wrap_mode=Pango.WrapMode.WORD_CHAR, max_width_chars=24))

    def button(self, text, action, enabled=True):
        button = Gtk.Button(label=text, sensitive=enabled)
        label = button.get_child()
        label.set_line_wrap(True)
        label.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        label.set_max_width_chars(23)
        label.set_xalign(0)
        button.connect("clicked", lambda _: action())
        self.body.add(button)

    def password_field(self, placeholder):
        field = Gtk.Entry(visibility=False, input_purpose=Gtk.InputPurpose.PASSWORD,
                          input_hints=Gtk.InputHints.NO_SPELLCHECK)
        field.set_placeholder_text(placeholder)
        field.connect("destroy", lambda widget: widget.set_text(""))
        self.body.add(field)
        return field

    def setup(self):
        self.clear(self.request)
        self.label("Set up this phone’s Vault")
        self.label("Choose a passphrase you can remember. You’ll need it to unlock saved passwords.")
        self.entry = self.password_field("New Vault passphrase")
        confirm = self.password_field("Repeat passphrase")
        error = Gtk.Label(wrap=True)
        self.body.add(error)

        def create(*_):
            value = self.entry.get_text()
            if not value or confirm.get_text() != value:
                error.set_text("Enter the same passphrase twice.")
                confirm.set_text("")
                confirm.grab_focus()
                return
            self.request("create", passphrase=value)

        confirm.connect("activate", create)
        self.button("Create Vault", create)
        self.button("Cancel", self.request)
        self.show_all()
        self.entry.grab_focus()

    def unlock(self):
        self.clear()
        self.secret(None, True)

    def request(self, action="status", asks=False, **fields):
        """`asks`: this join needs a typed password, so its field opens while the join prepares."""
        self.dispose()
        self.clear()
        ssid = fields.get("ssid")
        if action in ("scan", "status"):
            fields["order"] = self.order
        if asks:
            self.secret(ssid, False)
        else:
            self.label({"scan": "Scanning…", "connect": "Joining…",
                        "unlock": "Unlocking…"}.get(action, "Checking Wi-Fi…"))
            self.button("Back", self.leave)
            self.show_all()
        entry = fields.get("entry")
        try:
            self.client = Client({"action": action, **fields},
                                 lambda result: self.result(result, ssid, action, entry))
        except GLib.Error:
            self.result({}, ssid, action)

    def networks(self, result, scanning):
        self.button("Back", self.leave)
        self.label("Wi-Fi")
        if not result["available"]:
            self.label("Wi-Fi is unavailable. Check airplane mode.")
            self.button("Try again", self.request)
        elif not result["enabled"]:
            self.label("Wi-Fi is off.")
            self.button("Turn on Wi-Fi", lambda: self.request("enable"))
        else:
            self.button("Scanning…" if scanning else "Scan", lambda: self.request("scan"), not scanning)
            self.order = [row["ssid"] for row in result["rows"]]
            if not self.order:
                self.label("No networks in range.")
            for row in result["rows"]:
                ssid = row["ssid"]
                self.button(ssid + "\n" + row["caption"],
                            lambda name=ssid, asks=row.get("asks", False):
                                self.request("connect", asks, ssid=name), row["canJoin"])
                if row.get("saved"):
                    self.button("Forget " + ssid, lambda name=ssid: self.forget(name))
            self.button("Turn off Wi-Fi", lambda: self.request("disable"))
            if scanning:
                # RequestScan acknowledges before NetworkManager publishes the results.
                def refreshed():
                    self.refresh = None
                    self.request()
                    return False
                self.refresh = GLib.timeout_add_seconds(3, refreshed)

    def forget(self, ssid):
        self.dispose()
        self.clear(self.request)
        self.label("Forget “" + ssid + "”? This phone will stop joining it automatically. "
                   "The Vault password stays saved.")
        self.button("Forget", lambda: self.request("forget", ssid=ssid))
        self.button("Cancel", self.request)
        self.show_all()

    def secret(self, ssid, unlock):
        def cancel():
            if unlock:
                self.request()
            else:
                self.answer(None)

        def submit(*_):
            value = self.entry.get_text()
            if not value:
                return
            self.entry.set_text("")
            if unlock:
                self.request("unlock", passphrase=value, minutes=int(duration.get_active_id()))
            else:
                self.answer(value)

        self.back = cancel
        self.label("Unlock this phone’s Vault" if unlock else "Join " + ssid)
        self.label("Enter the Vault passphrase." if unlock else
                   "Your Vault saves this password for this network.")
        self.entry = self.password_field("Vault passphrase" if unlock else "Wi-Fi password")
        self.entry.connect("activate", submit)
        if unlock:
            duration = Gtk.ComboBoxText()
            duration.append("0", "Unlock once")
            duration.append("5", "Unlock for 5 minutes")
            duration.set_active(1)
            self.body.add(duration)
        self.button("Unlock" if unlock else "Join", submit)
        self.button("Cancel", cancel)
        self.show_all()
        self.entry.grab_focus()

    def answer(self, value):
        if not self.asked and value is None:
            self.request()  # Ends the join, which declines a question still on its way.
            return
        self.clear()
        self.label("Joining…" if value else "Cancelling…")
        self.show_all()
        if self.asked:
            self.client.send(value)
        else:
            self.typed = value

    def result(self, result, ssid, action, entry=None):
        state = result.get("state")
        if state == "password":
            self.asked = True
            if self.typed is not None:
                self.client.send(self.typed)
                self.typed = None
            elif self.entry is None:
                self.clear()
                self.secret(ssid, False)
            return
        self.clear()
        self.client = self.typed = None
        if state == "networks":
            self.networks(result, action in ("scan", "enable"))
        elif state == "joined":
            self.joined()
            return
        elif state == "unlocked":
            self.label("Vault unlocked. Choose the network again.")
            self.button("Wi-Fi", self.request)
        elif state == "cancelled":
            self.request()
            return
        else:
            if state == "setup":
                self.label("Set up your Vault to save a Wi-Fi password.")
                self.button("Set up Vault", self.setup)
            elif action == "create":
                self.label("Could not set up the Vault. Check Wi-Fi and try again.")
            elif state == "unlock" or action == "unlock":
                self.label("Unlock the Vault to join Wi-Fi." if state == "unlock" else
                           "Could not unlock the Vault. Try again.")
                self.button("Unlock Vault", self.unlock)
            elif state == "correct":
                self.label("Wrong password for " + ssid + ".")
                choice = {"entry": entry} if entry else {}
                self.button("Update password", lambda: self.request("connect", True, ssid=ssid, correct=True, **choice))
            elif state == "choose":
                self.label("Choose a saved password for " + ssid)
                for choice in result["choices"]:
                    self.button(choice["label"], lambda key=choice["id"]:
                                self.request("connect", ssid=ssid, entry=key))
            elif state == "locked":
                self.label("Unlock this phone before changing Wi-Fi.")
            elif state == "failed":
                self.label("Couldn’t join the network. Move closer and try again.")
            elif state == "refused":
                self.label("The phone couldn’t change Wi-Fi. Check airplane mode and try again.")
            elif state == "off":
                self.label("Wi-Fi is off. Turn it on and try again.")
                self.button("Turn on Wi-Fi", lambda: self.request("enable"))
            elif state == "missing":
                self.label(ssid + " is no longer in range. Move closer and scan again.")
            elif state == "changed":
                self.label("The network changed. Scan again and choose the network.")
            elif state == "unsupported":
                self.label("This phone can’t join that type of network. Choose another network.")
            elif state == "timeout":
                self.label("Joining took too long. Check Wi-Fi before trying again.")
            elif state == "unavailable":
                self.label("Wi-Fi is unavailable. Check airplane mode and try again.")
            elif action == "connect":
                self.label("Could not confirm the connection. Check Wi-Fi before trying again.")
            else:
                self.label("Wi-Fi is unavailable. Try again.")
            self.button("Check Wi-Fi" if action == "connect" else "Try again", self.request)
            self.button("Back", self.leave)
        self.show_all()
