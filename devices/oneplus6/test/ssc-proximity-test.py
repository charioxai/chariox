#!/usr/bin/env python3
"""Unit and D-Bus integration tests for devices/oneplus6/bundle/sensors/chariox-ssc-proximity."""
from __future__ import annotations

import importlib.machinery
import importlib.util
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.dont_write_bytecode = True

from gi.repository import Gio, GLib

REPO_ONEPLUS6 = pathlib.Path(__file__).resolve().parents[1]
DAEMON_PATH = REPO_ONEPLUS6 / "bundle" / "sensors" / "chariox-ssc-proximity"

loader = importlib.machinery.SourceFileLoader("chariox_ssc_proximity", str(DAEMON_PATH))
spec = importlib.util.spec_from_loader(loader.name, loader)
assert spec is not None
mod = importlib.util.module_from_spec(spec)
sys.modules[loader.name] = mod
loader.exec_module(mod)


def _pack_suid_response(data_type: str, uids: list[mod.SscUid]) -> bytes:
    out = mod._pb_bytes(1, data_type.encode("utf-8"))
    for uid in uids:
        out += mod._pb_bytes(2, mod.encode_ssc_uid(uid))
    return out


def _pack_attr(attr_id: int, value_blob: bytes) -> bytes:
    arr = mod._pb_bytes(1, value_blob)
    return mod._pb_varint(1, attr_id) + mod._pb_bytes(2, arr)


def _pack_attr_response(*, name: str, vendor: str, available: bool, stream_type: int, sample_rate: float) -> bytes:
    parts = [
        _pack_attr(mod.SSC_ATTR_NAME, mod._pb_bytes(2, name.encode("utf-8"))),
        _pack_attr(mod.SSC_ATTR_VENDOR, mod._pb_bytes(2, vendor.encode("utf-8"))),
        _pack_attr(mod.SSC_ATTR_AVAILABLE, mod._pb_varint(5, 1 if available else 0)),
        _pack_attr(mod.SSC_ATTR_SAMPLE_RATE, mod._pb_float(3, sample_rate)),
        _pack_attr(mod.SSC_ATTR_STREAM_TYPE, mod._pb_fixed64(4, stream_type)),
    ]
    return b"".join(mod._pb_bytes(1, p) for p in parts)


def _pack_client_response(uid: mod.SscUid, msg_id: int, payload: bytes, timestamp: int = 123456) -> bytes:
    body = mod._pb_fixed32(1, msg_id) + mod._pb_fixed64(2, timestamp) + mod._pb_bytes(3, payload)
    return mod._pb_bytes(1, mod.encode_ssc_uid(uid)) + mod._pb_bytes(2, body)


def _pack_qmi_indication(protobuf: bytes, *, large: bool = True, txn_id: int = 1) -> bytes:
    client_id_tlv = mod.encode_qmi_tlv(0x01, struct.pack("<Q" if large else "<I", 1))
    data_tlv = mod.encode_qmi_tlv(0x02, struct.pack("<H", len(protobuf)) + protobuf)
    payload = client_id_tlv + data_tlv
    msg_id = mod.QMI_SSC_REPORT_LARGE_MSG_ID if large else mod.QMI_SSC_REPORT_SMALL_MSG_ID
    header = mod.QMI_HEADER_STRUCT.pack(mod.QMI_TYPE_INDICATION, txn_id, msg_id, len(payload))
    return header + payload


def _pack_qmi_control_ok(txn_id: int) -> bytes:
    res = mod.encode_qmi_tlv(mod.QMI_SSC_CONTROL_TLV_RESULT, struct.pack("<HH", 0, 0))
    header = mod.QMI_HEADER_STRUCT.pack(mod.QMI_TYPE_RESPONSE, txn_id, mod.QMI_SSC_CONTROL_MSG_ID, len(res))
    return header + res


def _pack_proximity_sample(near: int, distance: int = 0, accuracy: int = 3) -> bytes:
    return mod._pb_varint(1, near) + mod._pb_varint(2, distance) + mod._pb_varint(3, accuracy)


def _decode_client_request(pb: bytes) -> tuple[mod.SscUid, int, bytes]:
    uid = None
    msg_id = None
    body_msg = b""
    for field, wtype, val in mod.pb_iter_fields(pb):
        if field == 1 and wtype == 2 and isinstance(val, bytes):
            uid = mod.decode_ssc_uid(val)
        elif field == 2 and wtype == 5 and isinstance(val, bytes):
            (msg_id,) = struct.unpack("<I", val)
        elif field == 4 and wtype == 2 and isinstance(val, bytes):
            for bf, bw, bv in mod.pb_iter_fields(val):
                if bf == 2 and bw == 2 and isinstance(bv, bytes):
                    body_msg = bv
    assert uid is not None and msg_id is not None
    return uid, msg_id, body_msg


def _pump_until(predicate, timeout_s: float = 3.0) -> bool:
    ctx = GLib.MainContext.default()
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        while ctx.iteration(False):
            pass
        if predicate():
            return True
        time.sleep(0.01)
    while ctx.iteration(False):
        pass
    return bool(predicate())


class MockSscQrtrServer:
    """In-process mock QRTR control + SSC service over real AF_QIPCRTR or AF_INET UDP sockets."""

    def __init__(self, *, use_qrtr: bool = True, stream_type: int = mod.SSC_STREAM_ON_CHANGE, registry_failures: int = 1) -> None:
        self.stream_type = stream_type
        self.registry_failures_remaining = registry_failures
        self.prox_uid = mod.SscUid(low=0x1122334455667788, high=0x99AABBCCDDEEFF00)
        self.enabled_events: list[int] = []
        self.disabled_count = 0
        self.client_addr = None
        self._stop = threading.Event()

        if use_qrtr:
            self.ctrl_sock = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            self.svc_sock = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            node = self.ctrl_sock.getsockname()[0]
            self.ctrl_sock.bind((node, 0))
            self.svc_sock.bind((node, 0))
        else:
            self.ctrl_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            self.svc_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            self.ctrl_sock.bind(("127.0.0.1", 0))
            self.svc_sock.bind(("127.0.0.1", 0))
        self.ctrl_sock.settimeout(0.05)
        self.svc_sock.settimeout(0.05)
        self.ctrl_addr = self.ctrl_sock.getsockname()
        self.svc_addr = self.svc_sock.getsockname()
        self.use_qrtr = use_qrtr
        self._thread = threading.Thread(target=self._run, daemon=True)

    def start(self) -> None:
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        self._thread.join(timeout=2.0)
        self.ctrl_sock.close()
        self.svc_sock.close()

    def make_client_socket(self):
        if self.use_qrtr:
            sock = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            sock.bind((sock.getsockname()[0], 0))
        else:
            sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            sock.bind(("127.0.0.1", 0))
        sock.setblocking(False)
        return sock, self.ctrl_addr

    def send_proximity(self, near: bool, distance: int = 0, accuracy: int = 3) -> None:
        assert self.client_addr is not None
        pb = _pack_client_response(
            self.prox_uid,
            mod.SSC_MSG_REPORT_PROXIMITY,
            _pack_proximity_sample(1 if near else 0, distance=distance, accuracy=accuracy),
        )
        self.svc_sock.sendto(_pack_qmi_indication(pb), self.client_addr)

    def send_del_server(self) -> None:
        assert self.client_addr is not None
        node, port = self.svc_addr if self.use_qrtr else (1, self.svc_addr[1])
        pkt = mod.QRTR_CTRL_STRUCT.pack(mod.QRTR_TYPE_DEL_SERVER, mod.SSC_SERVICE_ID, 0, node, port)
        self.ctrl_sock.sendto(pkt, self.client_addr)

    def send_new_server(self) -> None:
        assert self.client_addr is not None
        node, port = self.svc_addr if self.use_qrtr else (1, self.svc_addr[1])
        pkt = mod.QRTR_CTRL_STRUCT.pack(mod.QRTR_TYPE_NEW_SERVER, mod.SSC_SERVICE_ID, 0, node, port)
        self.ctrl_sock.sendto(pkt, self.client_addr)

    def _run(self) -> None:
        suid_uid = mod.SscUid(low=mod.SSC_SUID_UID_LOW, high=mod.SSC_SUID_UID_HIGH)
        reg_uid = mod.SscUid(low=0x1, high=0x2)
        while not self._stop.is_set():
            try:
                data, addr = self.ctrl_sock.recvfrom(4096)
                self.client_addr = addr
                parsed = mod.parse_qrtr_ctrl_pkt(data)
                if parsed and parsed[0] == mod.QRTR_TYPE_NEW_LOOKUP and parsed[1] == mod.SSC_SERVICE_ID:
                    self.send_new_server()
            except socket.timeout:
                pass
            except OSError:
                break

            try:
                data, addr = self.svc_sock.recvfrom(65536)
                self.client_addr = addr
                msg_type, txn_id, msg_id, tlvs = mod.parse_qmi_message(data)
                if msg_type != mod.QMI_TYPE_REQUEST or msg_id != mod.QMI_SSC_CONTROL_MSG_ID:
                    continue
                self.svc_sock.sendto(_pack_qmi_control_ok(txn_id), addr)
                raw = tlvs[mod.QMI_SSC_CONTROL_TLV_DATA]
                (pb_len,) = struct.unpack_from("<H", raw, 0)
                uid, req_msg_id, body_msg = _decode_client_request(raw[2 : 2 + pb_len])
                if uid == suid_uid and req_msg_id == mod.SSC_MSG_DISCOVER_SUID:
                    dtype = ""
                    for f, w, v in mod.pb_iter_fields(body_msg):
                        if f == 1 and w == 2 and isinstance(v, bytes):
                            dtype = v.decode("utf-8")
                    if dtype == "registry":
                        if self.registry_failures_remaining > 0:
                            self.registry_failures_remaining -= 1
                            resp_uids = []
                        else:
                            resp_uids = [reg_uid]
                    elif dtype == "proximity":
                        resp_uids = [self.prox_uid]
                    else:
                        resp_uids = []
                    pb = _pack_client_response(suid_uid, mod.SSC_MSG_RESPONSE_SUID, _pack_suid_response(dtype, resp_uids))
                    self.svc_sock.sendto(_pack_qmi_indication(pb, txn_id=txn_id), addr)
                elif uid == self.prox_uid and req_msg_id == mod.SSC_MSG_GET_ATTRIBUTES:
                    attr_pb = _pack_attr_response(
                        name="tmd2725 Proximity",
                        vendor="ams",
                        available=True,
                        stream_type=self.stream_type,
                        sample_rate=5.0,
                    )
                    pb = _pack_client_response(self.prox_uid, mod.SSC_MSG_RESPONSE_GET_ATTRIBUTES, attr_pb)
                    self.svc_sock.sendto(_pack_qmi_indication(pb, txn_id=txn_id), addr)
                elif uid == self.prox_uid and req_msg_id in (mod.SSC_MSG_ENABLE_ON_CHANGE, mod.SSC_MSG_ENABLE_CONTINUOUS):
                    self.enabled_events.append(req_msg_id)
                    # Real SLPI immediately emits an initial FAR sample upon enable.
                    self.send_proximity(False, distance=5, accuracy=3)
                elif uid == self.prox_uid and req_msg_id == mod.SSC_MSG_DISABLE_REPORT:
                    self.disabled_count += 1
            except socket.timeout:
                pass
            except OSError:
                break


class SscProtocolCodecTests(unittest.TestCase):
    def test_decodes_real_sdm845_strace_qmi_indication_vector(self) -> None:
        # Real Qualcomm SDM845 QMI SSC report-large indication from OnePlus 6 strace.
        raw = bytes.fromhex(
            "04 05 00 22 00 53 00 "
            "01 08 00 a9 19 00 00 00 00 00 00 "
            "02 45 00 43 00 "
            "0a 12 09 ab ab ab ab ab ab ab ab 11 ab ab ab ab ab ab ab ab "
            "12 2d 0d 00 03 00 00 11 8a a3 6a 89 3c 35 00 00 "
            "1a 1d 0a 07 67 72 61 76 69 74 79 "
            "12 12 09 2e f5 5b f6 c0 98 43 a7 11 a5 a6 50 68 2d 5a d4 c5"
        )
        msg_type, txn_id, msg_id, tlvs = mod.parse_qmi_message(raw)
        self.assertEqual(msg_type, mod.QMI_TYPE_INDICATION)
        self.assertEqual(txn_id, 5)
        self.assertEqual(msg_id, mod.QMI_SSC_REPORT_LARGE_MSG_ID)
        pb = mod.extract_ssc_indication_protobuf(msg_type, msg_id, tlvs)
        self.assertIsNotNone(pb)
        resp = mod.decode_ssc_client_response(pb)
        self.assertEqual(resp.uid, mod.SscUid(low=mod.SSC_SUID_UID_LOW, high=mod.SSC_SUID_UID_HIGH))
        self.assertEqual(len(resp.events), 1)
        self.assertEqual(resp.events[0].msg_id, mod.SSC_MSG_RESPONSE_SUID)
        dtype, uids = mod.decode_suid_response(resp.events[0].payload)
        self.assertEqual(dtype, "gravity")
        self.assertEqual(uids, [mod.SscUid(low=0xA74398C0F65BF52E, high=0xC5D45A2D6850A6A5)])

    def test_qmi_control_request_round_trip(self) -> None:
        uid = mod.SscUid(low=0x1, high=0x2)
        pb = mod.encode_ssc_client_request(uid, mod.SSC_MSG_ENABLE_ON_CHANGE, None)
        pkt = mod.encode_qmi_ssc_control_request(7, pb)
        msg_type, txn_id, msg_id, tlvs = mod.parse_qmi_message(pkt)
        self.assertEqual((msg_type, txn_id, msg_id), (mod.QMI_TYPE_REQUEST, 7, mod.QMI_SSC_CONTROL_MSG_ID))
        self.assertEqual(tlvs[mod.QMI_SSC_CONTROL_TLV_REPORT_TYPE], b"\x01")
        raw = tlvs[mod.QMI_SSC_CONTROL_TLV_DATA]
        (pb_len,) = struct.unpack_from("<H", raw, 0)
        self.assertEqual(raw[2 : 2 + pb_len], pb)

    def test_proximity_standard_and_davinci_decoders(self) -> None:
        far = mod.decode_proximity_response(mod.SSC_MSG_REPORT_PROXIMITY, _pack_proximity_sample(0, 10, 3))
        near = mod.decode_proximity_response(mod.SSC_MSG_REPORT_PROXIMITY, _pack_proximity_sample(1, 0, 3))
        self.assertEqual(far, mod.SscProximitySample(near=False, distance=10, accuracy=3))
        self.assertEqual(near, mod.SscProximitySample(near=True, distance=0, accuracy=3))
        davinci_near = mod._pb_bytes(1, struct.pack("<ffff", 1.0, 0.0, 0.0, 0.0)) + mod._pb_varint(2, 3)
        self.assertEqual(
            mod.decode_proximity_response(mod.SSC_MSG_REPORT_MEASUREMENT, davinci_near),
            mod.SscProximitySample(near=True, distance=0, accuracy=3),
        )
        # Invalid near value is safely ignored.
        self.assertIsNone(mod.decode_proximity_response(mod.SSC_MSG_REPORT_PROXIMITY, _pack_proximity_sample(99)))


class SensorProxyIntegrationTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("DBUS_SESSION_BUS_ADDRESS"), "needs dbus-run-session")
    def test_dbus_sensor_proxy_lifecycle_refcount_disconnect_and_slpi_restart(self) -> None:
        # Use real AF_QIPCRTR when available on the host kernel.
        try:
            probe = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            probe.close()
            use_qrtr = True
        except OSError:
            use_qrtr = False

        server = MockSscQrtrServer(use_qrtr=use_qrtr, stream_type=mod.SSC_STREAM_ON_CHANGE, registry_failures=1)
        server.start()
        self.addCleanup(server.stop)

        service_conn = Gio.DBusConnection.new_for_address_sync(
            os.environ["DBUS_SESSION_BUS_ADDRESS"],
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        self.addCleanup(lambda: service_conn.close_sync(None))

        loop = GLib.MainLoop()
        service_box: list[mod.SensorProxyService] = []
        client = mod.SscProximityClient(
            on_availability=lambda a: service_box[0].on_availability_changed(a),
            on_proximity=lambda s: service_box[0].on_proximity_sample(s),
            socket_factory=server.make_client_socket,
            registry_poll_ms=50,
            discovery_retry_ms=50,
        )
        service = mod.SensorProxyService(service_conn, client=client)
        service_box.append(service)
        service.start(own_name=True)

        loop_thread = threading.Thread(target=loop.run, daemon=True)
        loop_thread.start()

        def stop_loop() -> None:
            GLib.idle_add(lambda: (service.stop(), loop.quit(), False)[-1])
            loop_thread.join(timeout=2.0)

        self.addCleanup(stop_loop)

        def wait_cond(pred, timeout_s: float = 3.0) -> bool:
            deadline = time.monotonic() + timeout_s
            while time.monotonic() < deadline:
                if pred():
                    return True
                time.sleep(0.01)
            return bool(pred())

        # Wait for registry retry + proximity discovery -> HasProximity becomes True while sensor stays OFF.
        self.assertTrue(wait_cond(lambda: service.has_proximity), "HasProximity never became True")
        self.assertEqual(server.enabled_events, [], "proximity sensor must stay disabled until claimed")

        conn = Gio.DBusConnection.new_for_address_sync(
            os.environ["DBUS_SESSION_BUS_ADDRESS"],
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        self.addCleanup(lambda: conn.close_sync(None))
        proxy = Gio.DBusProxy.new_sync(
            conn,
            Gio.DBusProxyFlags.NONE,
            None,
            mod.SENSOR_PROXY_NAME,
            mod.SENSOR_PROXY_PATH,
            mod.SENSOR_PROXY_NAME,
            None,
        )
        self.assertTrue(proxy.get_cached_property("HasProximity").unpack())
        self.assertFalse(proxy.get_cached_property("ProximityNear").unpack())

        # ClaimProximity activates SSC on-change reporting.
        proxy.call_sync("ClaimProximity", None, Gio.DBusCallFlags.NONE, -1, None)
        self.assertTrue(wait_cond(lambda: server.enabled_events == [mod.SSC_MSG_ENABLE_ON_CHANGE]))

        # Hardware NEAR -> ProximityNear flips True over D-Bus PropertiesChanged.
        server.send_proximity(True, distance=0, accuracy=3)
        self.assertTrue(wait_cond(lambda: bool(proxy.get_cached_property("ProximityNear").unpack())))

        # Second client on separate D-Bus connection claims too (refcount=2, no duplicate enable).
        conn2 = Gio.DBusConnection.new_for_address_sync(
            os.environ["DBUS_SESSION_BUS_ADDRESS"],
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        proxy2 = Gio.DBusProxy.new_sync(
            conn2,
            Gio.DBusProxyFlags.NONE,
            None,
            mod.SENSOR_PROXY_NAME,
            mod.SENSOR_PROXY_PATH,
            mod.SENSOR_PROXY_NAME,
            None,
        )
        proxy2.call_sync("ClaimProximity", None, Gio.DBusCallFlags.NONE, -1, None)
        self.assertTrue(wait_cond(lambda: len(service.claimants) == 2))
        self.assertEqual(len(server.enabled_events), 1)

        # First client releases -> still held by second client, stays enabled and NEAR.
        proxy.call_sync("ReleaseProximity", None, Gio.DBusCallFlags.NONE, -1, None)
        self.assertTrue(wait_cond(lambda: len(service.claimants) == 1))
        self.assertEqual(server.disabled_count, 0)
        self.assertTrue(proxy.get_cached_property("ProximityNear").unpack())

        # Second client crashes/closes its D-Bus connection -> NameOwnerChanged auto-releases & disables hardware!
        conn2.close_sync(None)
        self.assertTrue(wait_cond(lambda: len(service.claimants) == 0 and server.disabled_count == 1))
        self.assertTrue(wait_cond(lambda: not bool(proxy.get_cached_property("ProximityNear").unpack())))

        # Re-claim and simulate SLPI restart (DEL_SERVER -> NEW_SERVER): must clear ProximityNear during outage and re-enable on recovery.
        proxy.call_sync("ClaimProximity", None, Gio.DBusCallFlags.NONE, -1, None)
        self.assertTrue(wait_cond(lambda: len(service.claimants) == 1 and len(server.enabled_events) == 2))
        server.send_proximity(True, distance=0, accuracy=3)
        self.assertTrue(wait_cond(lambda: bool(proxy.get_cached_property("ProximityNear").unpack())))

        server.send_del_server()
        self.assertTrue(wait_cond(lambda: not bool(proxy.get_cached_property("HasProximity").unpack())))
        self.assertFalse(bool(proxy.get_cached_property("ProximityNear").unpack()))

        server.send_new_server()
        self.assertTrue(wait_cond(lambda: bool(proxy.get_cached_property("HasProximity").unpack()) and len(server.enabled_events) == 3))
        server.send_proximity(True, distance=0, accuracy=3)
        self.assertTrue(wait_cond(lambda: bool(proxy.get_cached_property("ProximityNear").unpack())))

        proxy.call_sync("ReleaseProximity", None, Gio.DBusCallFlags.NONE, -1, None)
        self.assertTrue(wait_cond(lambda: server.disabled_count == 2))

    def test_continuous_stream_type_sends_sample_rate_enable(self) -> None:
        try:
            probe = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            probe.close()
            use_qrtr = True
        except OSError:
            use_qrtr = False

        server = MockSscQrtrServer(use_qrtr=use_qrtr, stream_type=mod.SSC_STREAM_CONTINUOUS, registry_failures=0)
        server.start()
        self.addCleanup(server.stop)

        avail_log: list[bool] = []
        samples: list[mod.SscProximitySample] = []
        client = mod.SscProximityClient(
            on_availability=avail_log.append,
            on_proximity=samples.append,
            socket_factory=server.make_client_socket,
            registry_poll_ms=50,
            discovery_retry_ms=50,
        )
        client.start()
        self.addCleanup(client.stop)

        self.assertTrue(_pump_until(lambda: client.available))
        client.set_enabled(True)
        self.assertTrue(_pump_until(lambda: server.enabled_events == [mod.SSC_MSG_ENABLE_CONTINUOUS]))
        self.assertTrue(_pump_until(lambda: len(samples) >= 1 and samples[0].near is False))


    def test_attr_decoder_strips_c_nul_terminators(self) -> None:
        raw = _pack_attr_response(
            name="TMD3725_Proximity\x00",
            vendor="ams AG\x00",
            available=True,
            stream_type=mod.SSC_STREAM_ON_CHANGE,
            sample_rate=0.0,
        )
        attrs = mod.decode_attr_response(raw)
        self.assertEqual(attrs.name, "TMD3725_Proximity")
        self.assertEqual(attrs.vendor, "ams AG")
        self.assertTrue(attrs.available)
        self.assertEqual(attrs.stream_type, mod.SSC_STREAM_ON_CHANGE)

    @unittest.skipUnless(os.environ.get("DBUS_SESSION_BUS_ADDRESS"), "needs dbus-run-session")
    def test_kiosk_proximity_blanks_and_uncovers_from_ssc_hardware_events(self) -> None:
        """Prove kiosk_proximity.Proximity consumes net.hadess.SensorProxy exported by chariox-ssc-proximity."""
        import types
        from unittest.mock import patch

        # Stub GTK/GtkLayerShell so kiosk_proximity.py runs headless without a display server.
        fake_gio = types.SimpleNamespace(
            BusType=types.SimpleNamespace(SYSTEM=Gio.BusType.SESSION, SESSION=Gio.BusType.SESSION),
            DBusObjectManagerClient=Gio.DBusObjectManagerClient,
            DBusObjectManagerClientFlags=Gio.DBusObjectManagerClientFlags,
            DBusProxy=Gio.DBusProxy,
            DBusProxyFlags=Gio.DBusProxyFlags,
            DBusCallFlags=Gio.DBusCallFlags,
        )
        fake_gi_repo = types.ModuleType("gi.repository")
        fake_gi_repo.Gio = fake_gio
        fake_gi_repo.GLib = GLib
        fake_gi_repo.Gdk = types.SimpleNamespace(Cursor=types.SimpleNamespace(new_for_display=lambda *a: None), CursorType=types.SimpleNamespace(BLANK_CURSOR=0))
        fake_gi_repo.Gtk = types.SimpleNamespace(Window=object, CssProvider=object, STYLE_PROVIDER_PRIORITY_APPLICATION=0)
        fake_gi_repo.GtkLayerShell = types.SimpleNamespace()

        class FakeWindow:
            def __init__(self) -> None:
                self.visible = False

            def set_visible(self, val: bool) -> None:
                self.visible = bool(val)

        # Load kiosk_proximity.py directly from bundle/lockdown/.
        kp_path = REPO_ONEPLUS6 / "bundle" / "lockdown" / "kiosk_proximity.py"
        with patch.dict(sys.modules, {"gi.repository": fake_gi_repo}):
            kp_loader = importlib.machinery.SourceFileLoader("kiosk_proximity_under_test", str(kp_path))
            kp_spec = importlib.util.spec_from_loader(kp_loader.name, kp_loader)
            assert kp_spec is not None
            kp_mod = importlib.util.module_from_spec(kp_spec)
            kp_loader.exec_module(kp_mod)

        # Start mock ModemManager1 + real SensorProxyService + mock SSC QRTR server on session bus.
        try:
            probe = socket.socket(mod.AF_QIPCRTR, socket.SOCK_DGRAM, 0)
            probe.close()
            use_qrtr = True
        except OSError:
            use_qrtr = False

        server = MockSscQrtrServer(use_qrtr=use_qrtr, stream_type=mod.SSC_STREAM_ON_CHANGE, registry_failures=0)
        server.start()
        self.addCleanup(server.stop)

        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        mm_root = "/org/freedesktop/ModemManager1"
        mm_modem = mm_root + "/Modem/0"
        mm_call = mm_root + "/Call/0"
        mm_voice = "org.freedesktop.ModemManager1.Modem.Voice"
        mm_call_iface = "org.freedesktop.ModemManager1.Call"
        mm_props = {
            mm_voice: {"Calls": GLib.Variant("ao", [mm_call])},
            mm_call_iface: {"State": GLib.Variant("i", 3)},  # ringing in (not at ear)
        }
        reg_ids: list[int] = []

        def mm_get(_b, _s, _p, iface, key):
            return mm_props[iface][key]

        def mm_invoke(_b, _s, _p, _i, method, _args, reply):
            assert method == "GetManagedObjects"
            reply.return_value(GLib.Variant("(a{oa{sa{sv}}})", ({mm_modem: {mm_voice: mm_props[mm_voice]}},)))

        def reg_mm(path, iface, methods=""):
            props_xml = "".join(
                f'<property name="{k}" type="{v.get_type_string()}" access="read"/>'
                for k, v in mm_props.get(iface, {}).items()
            )
            xml = f'<node><interface name="{iface}">{methods}{props_xml}</interface></node>'
            info = Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0]
            reg_ids.append(bus.register_object(path, info, mm_invoke, mm_get, None))

        reg_mm(mm_root, "org.freedesktop.DBus.ObjectManager", '<method name="GetManagedObjects"><arg direction="out" type="a{oa{sa{sv}}}"/></method>')
        reg_mm(mm_modem, mm_voice)
        reg_mm(mm_call, mm_call_iface)
        mm_own = Gio.bus_own_name_on_connection(bus, "org.freedesktop.ModemManager1", Gio.BusNameOwnerFlags.NONE, None, None)

        def cleanup_mm() -> None:
            Gio.bus_unown_name(mm_own)
            for rid in reg_ids:
                bus.unregister_object(rid)

        self.addCleanup(cleanup_mm)

        service_conn = Gio.DBusConnection.new_for_address_sync(
            os.environ["DBUS_SESSION_BUS_ADDRESS"],
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        self.addCleanup(lambda: service_conn.close_sync(None))
        service_box: list[mod.SensorProxyService] = []
        client = mod.SscProximityClient(
            on_availability=lambda a: service_box[0].on_availability_changed(a),
            on_proximity=lambda s: service_box[0].on_proximity_sample(s),
            socket_factory=server.make_client_socket,
            registry_poll_ms=50,
            discovery_retry_ms=50,
        )
        service = mod.SensorProxyService(service_conn, client=client)
        service_box.append(service)
        service.start(own_name=True)
        self.addCleanup(service.stop)

        fake_win = FakeWindow()
        with patch.object(kp_mod, "cover", return_value=fake_win):
            prox = kp_mod.Proximity()

        self.assertTrue(_pump_until(lambda: service.has_proximity and prox.sensor is not None and mm_call in prox.calls and prox.calls[mm_call] is not None))
        # Incoming unanswered ring (State=3): must NOT claim or blank.
        self.assertEqual(server.enabled_events, [])
        self.assertFalse(fake_win.visible)

        # Call answered (State=4 active): kiosk_proximity claims proximity -> SSC enables hardware!
        mm_props[mm_call_iface]["State"] = GLib.Variant("i", 4)
        bus.emit_signal(
            None,
            mm_call,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (mm_call_iface, {"State": mm_props[mm_call_iface]["State"]}, [])),
        )
        self.assertTrue(_pump_until(lambda: len(server.enabled_events) == 1 and prox.ready))
        self.assertFalse(fake_win.visible)

        # Phone held to ear -> SSC reports NEAR=1 -> cover window blanks screen!
        server.send_proximity(True, distance=0, accuracy=3)
        self.assertTrue(_pump_until(lambda: fake_win.visible))

        # Phone pulled away -> SSC reports FAR=0 -> cover window uncovers screen!
        server.send_proximity(False, distance=1114112, accuracy=3)
        self.assertTrue(_pump_until(lambda: not fake_win.visible))

        # Held to ear again, then call hangs up (State=7) -> uncovers and disables SSC sensor!
        server.send_proximity(True, distance=0, accuracy=3)
        self.assertTrue(_pump_until(lambda: fake_win.visible))
        mm_props[mm_call_iface]["State"] = GLib.Variant("i", 7)
        bus.emit_signal(
            None,
            mm_call,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (mm_call_iface, {"State": mm_props[mm_call_iface]["State"]}, [])),
        )
        self.assertTrue(_pump_until(lambda: not fake_win.visible and server.disabled_count == 1))

    def test_install_script_dry_run_and_unit_file(self) -> None:
        installer = REPO_ONEPLUS6 / "bundle" / "sensors" / "install-ssc-proximity.sh"
        unit = REPO_ONEPLUS6 / "bundle" / "sensors" / "chariox-ssc-proximity.service"
        dbus_conf = REPO_ONEPLUS6 / "bundle" / "sensors" / "50-chariox-ssc-proximity.conf"
        self.assertTrue(installer.is_file())
        self.assertTrue(unit.is_file())
        self.assertTrue(dbus_conf.is_file())
        res = subprocess.run(["bash", str(installer), "--dry-run"], capture_output=True, text=True, check=False)
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("would: install /usr/local/libexec/chariox/chariox-ssc-proximity", res.stdout)
        self.assertIn("would: install /etc/systemd/system/chariox-ssc-proximity.service", res.stdout)
        self.assertIn("would: install /etc/dbus-1/system.d/50-chariox-ssc-proximity.conf", res.stdout)
        self.assertIn("would: re-enable chariox-ssc-proximity.service", res.stdout)

    @unittest.skipUnless(shutil.which("systemd-analyze"), "needs systemd-analyze")
    def test_unit_starts_at_boot_after_mobian_hexagonrpcd_without_an_ordering_cycle(self) -> None:
        # Mobian's hexagonrpcd.service: After=multi-user.target, WantedBy=default.target (graphical).
        # The bridge waits for it, so systemd's real boot transaction must keep the bridge's start job.
        unit = (REPO_ONEPLUS6 / "bundle" / "sensors" / "chariox-ssc-proximity.service").read_text()
        wanted_by = [line.split("=", 1)[1].strip() for line in unit.splitlines() if line.startswith("WantedBy=")]
        self.assertEqual(len(wanted_by), 1, unit)
        with tempfile.TemporaryDirectory() as units:
            root = pathlib.Path(units)
            (root / "hexagonrpcd.service").write_text(
                "[Unit]\nAfter=multi-user.target\nBefore=shutdown.target\n[Service]\nExecStart=/bin/true\n"
            )
            runnable = "\n".join(
                "ExecStart=/bin/true" if line.startswith("ExecStart=") else line
                for line in unit.splitlines()
                if not line.startswith("ConditionPathExists=")
            )
            (root / "chariox-ssc-proximity.service").write_text(runnable + "\n")
            for target, service in ((wanted_by[0], "chariox-ssc-proximity.service"), ("graphical.target", "hexagonrpcd.service")):
                wants = root / f"{target}.wants"
                wants.mkdir(exist_ok=True)
                (wants / service).symlink_to(root / service)
            res = subprocess.run(
                ["systemd-analyze", "verify", "--man=no", "graphical.target"],
                capture_output=True,
                text=True,
                check=False,
                env={**os.environ, "SYSTEMD_UNIT_PATH": f"{root}:"},
            )
        self.assertNotIn("ordering cycle", res.stdout + res.stderr)
        self.assertNotIn("chariox-ssc-proximity.service/start deleted", res.stdout + res.stderr)


if __name__ == "__main__":
    if not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        res = subprocess.run(["dbus-run-session", "--", sys.executable, __file__, *sys.argv[1:]])
        raise SystemExit(res.returncode)
    unittest.main()
