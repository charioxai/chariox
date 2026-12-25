# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Run under a display (xvfb-run -a python3 -B test/kiosk-wifi.py)."""
import runpy
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch
from urllib.parse import urlsplit

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gtk

bundle = Path(__file__).resolve().parents[1] / "bundle" / "lockdown"
sys.path.insert(0, str(bundle))
# Only the compositor-specific window placement needs a Wayland display.
with patch.object(gi, "require_version", lambda *args: None), \
        patch("gi.repository.GtkLayerShell", create=True):
    kiosk = runpy.run_path(str(bundle / "kiosk-start"))


def widgets(root):
    yield root
    if isinstance(root, Gtk.Container):
        for child in root.get_children():
            yield from widgets(child)


class Startup(unittest.TestCase):
    def test_only_the_visible_browser_app_can_open_local_settings(self):
        page, source = Mock(), Mock()
        source.get_process_id.return_value = 41
        source.get_role.return_value = Atspi.Role.PUSH_BUTTON
        source.get_parent.return_value = page
        page.get_role.return_value = Atspi.Role.DOCUMENT_WEB
        page.get_document_attribute_value.return_value = "https://app.test/terminal"
        permitted = kiosk["wifi_requested"]
        origin = urlsplit("https://app.test/start")
        with patch.dict(permitted.__globals__, visible_document=lambda _: page):
            for button in ("chariox-wifi-settings", "chariox-wifi-quick"):
                source.get_attributes.return_value = {"id": button}
                self.assertTrue(permitted(source, 41, origin))
                self.assertFalse(permitted(source, 42, origin))
                self.assertFalse(permitted(source, 41, urlsplit("https://login.test")))
            source.get_attributes.return_value = {"id": "other"}
            self.assertFalse(permitted(source, 41, origin))
            source.get_attributes.return_value = {"id": "chariox-wifi-settings"}
            source.get_state_set.return_value.contains.return_value = False
            self.assertFalse(permitted(source, 41, origin))
            source.get_state_set.return_value.contains.return_value = True
            with patch.dict(permitted.__globals__, visible_document=lambda _: Mock()):
                self.assertFalse(permitted(source, 41, origin))
        source.get_name.assert_not_called()

    def test_offline_button_and_downward_swipe_open_the_same_panel(self):
        window = Gtk.Window()
        self.addCleanup(window.destroy)
        layout, box = Gtk.Box(), Gtk.Box()
        layout.add(box)
        window.add(layout)
        opened = []
        show = lambda *_: opened.append(True)
        gesture = kiosk["wifi_gesture"](window, show)
        self.assertFalse(any(isinstance(w, Gtk.Button) for w in widgets(window)))
        gesture.emit("drag-end", 80., 2.)
        gesture.emit("drag-end", 0., -160.)
        self.assertFalse(opened)
        gesture.emit("drag-end", 5., 160.)
        self.assertEqual(opened, [True])
        kiosk["show_offline"](box, lambda *_: None, show)
        buttons = {w.get_label(): w for w in widgets(window) if isinstance(w, Gtk.Button)}
        self.assertEqual(set(buttons), {"Retry", "Wi-Fi"})
        buttons["Wi-Fi"].clicked()
        self.assertEqual(opened, [True, True])


class Panel(unittest.TestCase):
    def setUp(self):
        import kiosk_wifi
        self.commands = []
        self.replies = []

        def client(request, receive):
            from unittest.mock import Mock
            self.commands.append(request)
            self.receive = receive
            return Mock(send=self.replies.append)

        replacement = patch.object(kiosk_wifi, "Client", client)
        replacement.start()
        self.addCleanup(replacement.stop)
        self.joined = []
        self.panel = kiosk_wifi.WifiPanel(lambda: None, lambda: self.joined.append(True))
        self.addCleanup(self.panel.destroy)
        self.panel.request()
        self.networks()

    def networks(self):
        self.receive({"state": "networks", "available": True, "enabled": True,
                      "rows": [{"ssid": name, "caption": "Password", "canJoin": True}
                               for name in ["Cafe", "Cafe ", "cafe"]]})

    def click(self, label):
        button, = (w for w in widgets(self.panel) if isinstance(w, Gtk.Button) and w.get_label() == label)
        button.clicked()

    def entry(self):
        entry, = (w for w in widgets(self.panel) if isinstance(w, Gtk.Entry))
        self.assertFalse(entry.get_visibility())
        self.assertEqual(entry.get_input_purpose(), Gtk.InputPurpose.PASSWORD)
        return entry

    def test_update_only_the_selected_saved_password(self):
        self.click("Cafe\nPassword")
        self.receive({"state": "choose", "choices": [
            {"id": "a", "label": "First"}, {"id": "b", "label": "Second"}]})
        self.click("Second")
        self.assertEqual(self.commands[-1]["entry"], "b")
        self.receive({"state": "correct"})
        self.click("Update password")
        self.assertEqual(self.commands[-1], {"action": "connect", "ssid": "Cafe",
                                             "entry": "b", "correct": True})
        self.receive({"state": "password"})
        self.entry().set_text("replacement")
        self.click("Join")
        self.receive({"state": "joined"})
        self.assertEqual(self.replies, ["replacement"])
        self.assertEqual(self.joined, [True])

    def test_exact_choice_and_recovery(self):
        self.click("Cafe \nPassword")
        self.assertEqual(self.commands[-1], {"action": "connect", "ssid": "Cafe "})
        self.receive({"state": "password"})
        self.entry().set_text("discard")
        self.click("Cancel")
        self.assertEqual(self.replies, [None])
        self.receive({"state": "cancelled"})
        self.networks()
        self.click("Cafe\nPassword")
        self.receive({"state": "password"})
        self.entry().set_text("first")
        self.click("Join")
        self.receive({"state": "correct"})
        self.click("Update password")
        self.assertEqual(self.commands[-1], {"action": "connect", "ssid": "Cafe", "correct": True})
        self.receive({"state": "password"})
        self.entry().set_text("second")
        self.entry().emit("activate")
        self.receive({"state": "joined"})
        self.assertEqual(self.joined, [True])
        self.assertEqual(self.replies, [None, "first", "second"])

    def test_password_field_opens_at_once_while_the_join_prepares(self):
        self.receive({"state": "networks", "available": True, "enabled": True,
                      "rows": [{"ssid": "Cafe", "caption": "Password", "canJoin": True, "asks": True}]})

        def labels():
            return [w.get_text() for w in widgets(self.panel) if isinstance(w, Gtk.Label)]

        # The question comes while the person types: nothing typed is lost.
        self.click("Cafe\nPassword")
        self.assertEqual(self.commands[-1], {"action": "connect", "ssid": "Cafe"})
        self.assertNotIn("Joining…", labels())
        self.entry().set_text("first")
        self.receive({"state": "password"})
        self.assertEqual(self.entry().get_text(), "first")
        self.click("Join")
        self.assertIn("Joining…", labels())
        self.assertEqual(self.replies, ["first"])

        # Typed before the question: it goes out once the question is there.
        self.receive({"state": "correct"})
        self.click("Update password")
        self.assertNotIn("Joining…", labels())
        self.entry().set_text("second")
        self.click("Join")
        self.assertIn("Joining…", labels())
        self.assertEqual(self.replies, ["first"])
        self.receive({"state": "password"})
        self.assertEqual(self.replies, ["first", "second"])
        self.receive({"state": "correct"})

        # Cancelled before the question: the join ends and nothing is sent.
        self.click("Update password")
        self.entry().set_text("discard")
        self.click("Cancel")
        self.assertEqual(self.commands[-1]["action"], "status")
        self.assertEqual(self.replies, ["first", "second"])

        # The network went away meanwhile: a waiting password is not kept.
        self.receive({"state": "networks", "available": True, "enabled": True,
                      "rows": [{"ssid": "Cafe", "caption": "Password", "canJoin": True, "asks": True}]})
        self.click("Cafe\nPassword")
        self.entry().set_text("discard")
        self.click("Join")
        self.receive({"state": "missing"})
        self.assertIsNone(self.panel.typed)
        self.assertEqual(self.replies, ["first", "second"])

    def test_first_start_requires_matching_masked_passphrases(self):
        self.click("Cafe\nPassword")
        self.receive({"state": "setup"})
        self.click("Set up Vault")
        first, second = (w for w in widgets(self.panel) if isinstance(w, Gtk.Entry))
        self.assertFalse(first.get_visibility() or second.get_visibility())
        first.set_text("fixture")
        second.set_text("different")
        self.click("Create Vault")
        self.assertEqual(self.commands[-1]["action"], "connect")
        second.set_text("fixture")
        self.click("Create Vault")
        self.assertEqual(self.commands[-1], {"action": "create", "passphrase": "fixture"})
        self.assertFalse(self.joined)

    def test_unlock_is_explicit_and_never_automatically_replays(self):
        self.click("cafe\nPassword")
        self.receive({"state": "unlock"})
        self.click("Unlock Vault")
        self.entry().set_text("discard")
        self.click("Cancel")
        self.assertEqual(self.commands[-1]["action"], "status")
        self.networks()
        self.click("cafe\nPassword")
        self.receive({"state": "unlock"})
        self.click("Unlock Vault")
        self.entry().set_text("fixture")
        self.click("Unlock")
        self.assertEqual(self.commands[-1]["action"], "unlock")
        self.receive({"state": "unlocked"})
        self.click("Wi-Fi")
        self.assertEqual(self.commands[-1]["action"], "status")
        self.assertFalse(self.joined)

    def test_join_failure_explains_the_next_step_without_raw_diagnostics(self):
        for state, expected in [("off", "Wi-Fi is off"), ("missing", "no longer in range"),
                                ("correct", "Wrong password"), ("timeout", "too long")]:
            self.networks()
            self.click("cafe\nPassword")
            self.receive({"state": state, "message": "raw failure"})
            labels = " ".join(w.get_text() for w in widgets(self.panel) if isinstance(w, Gtk.Label))
            self.assertIn(expected, labels)
            self.assertNotIn("raw failure", labels)
            self.click("Check Wi-Fi")

    def test_forget_requires_confirmation_and_preserves_exact_name(self):
        def saved():
            self.receive({"state": "networks", "available": True, "enabled": True,
                          "rows": [{"ssid": "Cafe ", "caption": "Saved",
                                    "canJoin": True, "saved": True}]})
        saved()
        self.click("Forget Cafe ")
        self.click("Cancel")
        self.assertEqual(self.commands[-1]["action"], "status")
        saved()
        self.click("Forget Cafe ")
        self.click("Forget")
        self.assertEqual(self.commands[-1], {"action": "forget", "ssid": "Cafe "})
        self.networks()
        self.click("Turn off Wi-Fi")
        self.assertEqual(self.commands[-1]["action"], "disable")
        self.receive({"state": "networks", "available": True, "enabled": False, "rows": []})
        self.click("Turn on Wi-Fi")
        self.assertEqual(self.commands[-1]["action"], "enable")

    def test_unavailable_then_retry_with_two_saved_entries(self):
        self.receive({"state": "unavailable"})
        self.click("Try again")
        self.networks()
        self.click("Cafe\nPassword")
        self.receive({"state": "choose", "choices": [{"label": "One", "id": "a"},
                                                     {"label": "Two", "id": "b"}]})
        self.click("Two")
        self.assertEqual(self.commands[-1], {"action": "connect", "ssid": "Cafe", "entry": "b"})
        self.receive({"state": "joined"})
        self.assertEqual(self.joined, [True])


if __name__ == "__main__":
    unittest.main()
