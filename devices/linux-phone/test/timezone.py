# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise the installed service against ModemManager and timedated on a private bus."""
import os
import subprocess
import tempfile
import time

import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

MM = "org.freedesktop.ModemManager1"
ROOT = "/org/freedesktop/ModemManager1"
MODEM = MM + ".Modem.Modem3gpp"
TIME = "org.freedesktop.timedate1"
PROPS = "org.freedesktop.DBus.Properties"


class Manager(dbus.service.Object):
    operator = "26201"

    @dbus.service.method("org.freedesktop.DBus.ObjectManager", out_signature="a{oa{sa{sv}}}")
    def GetManagedObjects(self):
        return {ROOT + "/Modem/0": {MODEM: {"OperatorCode": self.operator}}}


class Modem(dbus.service.Object):
    @dbus.service.signal(PROPS, signature="sa{sv}as")
    def PropertiesChanged(self, interface, properties, invalidated):
        pass


class Clock(dbus.service.Object):
    zone = "Etc/UTC"
    writes = []
    reads = 0

    @dbus.service.method(PROPS, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        assert (interface, name) == (TIME, "Timezone")
        self.reads += 1
        return self.zone

    @dbus.service.method(TIME, in_signature="sb")
    def SetTimezone(self, zone, interactive):
        assert not interactive
        self.zone = str(zone)
        self.writes.append(self.zone)


def wait_for(predicate):
    deadline = time.monotonic() + 5
    while not predicate():
        if worker.poll() is not None or time.monotonic() > deadline:
            raise AssertionError("service failed or timed out")
        GLib.MainContext.default().iteration(False)
        time.sleep(0.005)


DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = os.environ["DBUS_SESSION_BUS_ADDRESS"]
manager = Manager(bus, ROOT)
modem = Modem(bus, ROOT + "/Modem/0")
clock = Clock(bus, "/org/freedesktop/timedate1")
bus.request_name(MM)
bus.request_name(TIME)
with tempfile.TemporaryFile() as logs:
    def logged(message):
        return message in os.pread(logs.fileno(), 8192, 0)

    for run in range(2):
        worker = subprocess.Popen(["/usr/local/libexec/chariox/chariox-timezone"], stderr=logs)
        try:
            if run == 0:
                wait_for(lambda: clock.zone == "Europe/Berlin")
                print("PASS MCC 262 sets Europe/Berlin at startup")
            else:
                wait_for(lambda: clock.reads == 2)
                modem.PropertiesChanged(MODEM, {"OperatorCode": "310260"}, [])
                wait_for(lambda: logged(b"US has "))
                assert clock.writes == ["Europe/Berlin"]
                print("PASS second startup and US registration leave the zone unchanged")
                modem.PropertiesChanged(MODEM, {"OperatorCode": "20801"}, [])
                wait_for(lambda: clock.zone == "Europe/Paris")
                assert clock.writes == ["Europe/Berlin", "Europe/Paris"]
                print("PASS a new registration sets Europe/Paris without a restart")
        finally:
            worker.terminate()
            worker.wait(timeout=5)
            print(os.pread(logs.fileno(), 8192, 0).decode())
