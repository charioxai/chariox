# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Model the phone services on the test session bus, never on a real system bus."""
from gi.repository import Gio, GLib

MM = "org.freedesktop.ModemManager1"
ROOT = "/org/freedesktop/ModemManager1"
VOICE = MM + ".Modem.Voice"
CALL = MM + ".Call"
MODEM = ROOT + "/Modem/0"
PATH = ROOT + "/Call/0"
SENSOR = "net.hadess.SensorProxy"
PROXIMITY = "/net/hadess/SensorProxy"


class Phone:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.claimed = False
        self.observed = False
        self.asked = []
        self.props = {
            VOICE: {"Calls": GLib.Variant("ao", [PATH])},
            CALL: {"State": GLib.Variant("i", 3)},
            SENSOR: {"HasProximity": GLib.Variant("b", True), "ProximityNear": GLib.Variant("b", True)},
        }
        self.register(ROOT, "org.freedesktop.DBus.ObjectManager",
                      '<method name="GetManagedObjects"><arg direction="out" type="a{oa{sa{sv}}}"/></method>')
        self.register(MODEM, VOICE)
        self.register(PATH, CALL, '<method name="Accept"/><method name="Hangup"/>')
        self.register(PROXIMITY, SENSOR, '<method name="ClaimProximity"/><method name="ReleaseProximity"/>')
        self.modem = self.own(MM)
        self.sensor = self.own(SENSOR)

    def own(self, name):
        return Gio.bus_own_name_on_connection(self.bus, name, Gio.BusNameOwnerFlags.NONE, None, None)

    def register(self, path, interface, methods=""):
        properties = "".join(f'<property name="{k}" type="{v.get_type_string()}" access="read"/>'
                             for k, v in self.props.get(interface, {}).items())
        xml = f'<node><interface name="{interface}">{methods}{properties}</interface></node>'
        info = Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0]
        self.bus.register_object(path, info, self.invoke, self.get, None)

    def get(self, bus, sender, path, interface, key):
        if interface == CALL and key == "State":
            self.observed = True
        return self.props[interface][key]

    def invoke(self, bus, sender, path, interface, method, args, reply):
        if method == "GetManagedObjects":
            objects = {MODEM: {VOICE: self.props[VOICE]}}
            reply.return_value(GLib.Variant("(a{oa{sa{sv}}})", (objects,)))
        elif method in ("Accept", "Hangup"):
            self.asked.append(method)
            reply.return_value(None)
            self.change(CALL, "State", 4 if method == "Accept" else 7)
        else:
            assert method in ("ClaimProximity", "ReleaseProximity")
            self.claimed = method == "ClaimProximity"
            reply.return_value(None)

    def change(self, interface, key, value):
        path = {VOICE: MODEM, CALL: PATH, SENSOR: PROXIMITY}[interface]
        props = self.props[interface]
        props[key] = GLib.Variant(props[key].get_type_string(), value)
        self.bus.emit_signal(None, path, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                             GLib.Variant("(sa{sv}as)", (interface, {key: props[key]}, [])))


def check_proximity(phone, wait_for, screen):
    def black():
        return screen().getextrema() == ((0, 0),) * 3

    def covered():
        return phone.claimed and black()

    def restored():
        return not phone.claimed and not black()

    wait_for(lambda: phone.observed and restored())
    phone.change(CALL, "State", 4)
    wait_for(covered)
    phone.change(SENSOR, "ProximityNear", False)
    wait_for(lambda: phone.claimed and not black())
    phone.change(SENSOR, "ProximityNear", True)
    wait_for(covered)
    phone.change(CALL, "State", 3)
    wait_for(restored)
    phone.change(CALL, "State", 5)
    wait_for(covered)
    phone.change(CALL, "State", 7)
    wait_for(restored)
    phone.change(CALL, "State", 2)
    wait_for(covered)
    Gio.bus_unown_name(phone.sensor)
    wait_for(lambda: not black())
    phone.claimed = False
    phone.sensor = phone.own(SENSOR)
    wait_for(covered)
    phone.change(VOICE, "Calls", [])
    wait_for(restored)
    phone.change(VOICE, "Calls", [PATH])
    wait_for(covered)
    Gio.bus_unown_name(phone.modem)
    wait_for(restored)
    Gio.bus_unown_name(phone.sensor)
    print("PASS proximity blank, uncover, held call, end, sensor restart, voice removal and modem loss", flush=True)
