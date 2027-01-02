# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Protect the local touchscreen while a cellular conversation is at the ear."""
import sys

from gi.repository import Gdk, Gio, GLib, Gtk, GtkLayerShell as Layer

MM = "org.freedesktop.ModemManager1"
VOICE = MM + ".Modem.Voice"
SENSOR = "net.hadess.SensorProxy"
# MMCallState: dialing, ringing out, active, held. Keep an unanswered incoming ring usable.
# The locked screen stays lit during a held call too (kiosk_screen.py), so the ear must not reach it.
AT_EAR = {1, 2, 4, 5}


def cover():
    # A compositor surface above Chromium and the keyboard consumes pointer and
    # touch input without changing the app's layout, audio or power state.
    window = Gtk.Window()
    Layer.init_for_window(window)
    Layer.set_layer(window, Layer.Layer.OVERLAY)
    Layer.set_exclusive_zone(window, -1)
    Layer.set_keyboard_mode(window, Layer.KeyboardMode.EXCLUSIVE)
    for edge in (Layer.Edge.TOP, Layer.Edge.BOTTOM, Layer.Edge.LEFT, Layer.Edge.RIGHT):
        Layer.set_anchor(window, edge, True)
    css = Gtk.CssProvider()
    css.load_from_data(b"window { background: black; }")
    window.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
    cursor = Gdk.Cursor.new_for_display(window.get_display(), Gdk.CursorType.BLANK_CURSOR)
    window.connect("realize", lambda widget: widget.get_window().set_cursor(cursor))
    return window


def cached(proxy, name):
    value = proxy.get_cached_property(name)
    return value.unpack() if value is not None else None


class Proximity:
    def __init__(self):
        self.window = cover()
        self.calls = {}
        self.sensor = None
        self.claim = None
        self.ready = False
        self._extra_claim = False
        self._on_near_changed = None
        self._last_reported_near = None
        self._probe_callbacks = []
        self._probe_timeout_id = None
        Gio.DBusObjectManagerClient.new_for_bus(
            Gio.BusType.SYSTEM, Gio.DBusObjectManagerClientFlags.DO_NOT_AUTO_START,
            MM, "/org/freedesktop/ModemManager1", callback=self.modems_ready)
        Gio.DBusProxy.new_for_bus(Gio.BusType.SYSTEM, Gio.DBusProxyFlags.NONE, None,
                                  SENSOR, "/net/hadess/SensorProxy", SENSOR, None, self.sensor_ready)

    def set_on_near_changed(self, callback):
        self._on_near_changed = callback
        self._last_reported_near = None

    def set_extra_claim(self, needed):
        needed = bool(needed)
        if needed == self._extra_claim:
            return
        self._extra_claim = needed
        if needed:
            self._last_reported_near = None
        self.update()

    def is_near(self):
        return bool(self.ready and self.sensor and cached(self.sensor, "ProximityNear"))

    def check_pocket_before_wake(self, callback, timeout_ms=120):
        """Row 3293: briefly probe proximity before waking a dark screen on touch without keeping the sensor on while resting."""
        sensor = self.sensor
        if not sensor or not sensor.get_name_owner() or not cached(sensor, "HasProximity"):
            callback(False)
            return
        if self.ready:
            callback(bool(cached(sensor, "ProximityNear")))
            return
        self._probe_callbacks.append(callback)
        if self._probe_timeout_id is None:
            self._probe_timeout_id = GLib.timeout_add(timeout_ms, self._finish_probe)
        self.update()

    def _finish_probe(self):
        if self._probe_timeout_id is not None:
            source_id = self._probe_timeout_id
            self._probe_timeout_id = None
            try:
                GLib.source_remove(source_id)
            except Exception:
                pass
        callbacks = self._probe_callbacks
        self._probe_callbacks = []
        near = self.is_near()
        for cb in callbacks:
            try:
                cb(near)
            except Exception as error:
                print("Proximity probe callback failed:", error, file=sys.stderr)
        self.update()
        return False

    def modems_ready(self, _, result):
        try:
            self.modems = Gio.DBusObjectManagerClient.new_for_bus_finish(result)
        except GLib.Error as error:
            print("Cannot watch voice activity:", error, file=sys.stderr)
            return
        for signal in ("object-added", "object-removed", "interface-added", "interface-removed"):
            self.modems.connect(signal, self.sync_calls)
        self.modems.connect("interface-proxy-properties-changed", self.modem_changed)
        self.sync_calls()

    def modem_changed(self, manager, obj, interface, properties, invalidated):
        if interface.get_interface_name() == VOICE:
            self.sync_calls()

    def sync_calls(self, *_):
        # ModemManager lists child paths on Voice. The children themselves
        # are not exported by the modem object manager.
        paths = set()
        for modem in self.modems.get_objects():
            voice = modem.get_interface(VOICE)
            if voice:
                paths.update(cached(voice, "Calls") or [])
        for path in self.calls.keys() - paths:
            del self.calls[path]
        for path in paths - self.calls.keys():
            self.calls[path] = None
            Gio.DBusProxy.new_for_bus(Gio.BusType.SYSTEM, Gio.DBusProxyFlags.DO_NOT_AUTO_START,
                                      None, MM, path, MM + ".Call", None, self.call_ready, path)
        self.update()

    def call_ready(self, _, result, path):
        try:
            proxy = Gio.DBusProxy.new_for_bus_finish(result)
        except GLib.Error as error:
            print("Cannot watch voice state:", error, file=sys.stderr)
            return
        if path in self.calls:
            self.calls[path] = proxy
            proxy.connect("g-properties-changed", self.update)
            self.update()

    def sensor_ready(self, _, result):
        try:
            self.sensor = Gio.DBusProxy.new_for_bus_finish(result)
        except GLib.Error as error:
            print("Cannot watch proximity:", error, file=sys.stderr)
            return
        self.sensor.connect("notify::g-name-owner", self.update)
        self.sensor.connect("g-properties-changed", self.update)
        self.update()

    def update(self, *_):
        sensor = self.sensor
        if not sensor:
            return
        owner = sensor.get_name_owner()
        active = any(cached(proxy, "State") in AT_EAR for proxy in self.calls.values() if proxy)
        want = (active or self._extra_claim or bool(self._probe_callbacks)) and owner and cached(sensor, "HasProximity")
        if self.claim and (not want or self.claim[0] != owner):
            if self.claim[0] == owner:
                sensor.call("ReleaseProximity", None, Gio.DBusCallFlags.NONE, -1, None, None)
            self.claim = None
            self.ready = False
            self._last_reported_near = None
        if want and not self.claim:
            self.claim = (owner, object())
            sensor.call("ClaimProximity", None, Gio.DBusCallFlags.NONE, -1, None,
                        self.claimed, self.claim)
        near = self.ready and bool(cached(sensor, "ProximityNear"))
        self.window.set_visible(active and near)
        if self.ready and self._probe_callbacks:
            self._finish_probe()
        if self._on_near_changed is not None and self.ready and near != self._last_reported_near:
            self._last_reported_near = near
            self._on_near_changed(near)

    def claimed(self, proxy, result, claim):
        try:
            proxy.call_finish(result)
        except GLib.Error as error:
            if self.claim is claim:
                self.claim = None
            print("Cannot monitor proximity:", error, file=sys.stderr)
            return
        if self.claim is claim:
            self.ready = True
            self.update()
