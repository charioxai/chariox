#!/usr/bin/env python3
"""Call-audio test for the OnePlus 6, phone side. Run as root ON THE PHONE (call-test.sh on b3 drives it).

Proves, during one real incoming cellular call, with the phone's microphone muted:
  A2  the caller's voice reaches a process on the phone as samples (WAV of the downlink)
  A3  audio played by a process on the phone reaches the caller (spoken prompt + the caller's own voice replayed)
and records probes A1 (nodes/PCMs idle vs in call), A4 (controls), A5 (callaudiod traffic), A6 (modem/call state).

It never dials and never sends anything. It answers the call only with --auto-answer; otherwise it waits for
the call to become active, whoever answers. Phone numbers and SIM/modem identifiers are masked in every file.

Audio path (patched q6 modules, see ../README.md):
  hw:0,5 MultiMedia6 capture  <- VOICE_RECORD_RX   what the caller says (downlink)
  hw:0,4 MultiMedia5 capture  <- VOICE_RECORD_TX   what is sent to the caller (uplink tap, evidence)
  hw:0,3 MultiMedia4 playback -> VOICE_PLAYBACK_TX audio mixed into the uplink
"""
import argparse
import json
import math
import os
import random
import re
import signal
import struct
import subprocess
import sys
import time
import wave

CARD = "0"
PCM_RX, PCM_TX, PCM_PLAY = "hw:0,5", "hw:0,4", "hw:0,3"
FE_RX, FE_TX, FE_PLAY = 6, 5, 4
RATE = 16000
ROUTES = [
    f"MultiMedia{FE_RX} Mixer VOICE_RECORD_RX",
    f"MultiMedia{FE_TX} Mixer VOICE_RECORD_TX",
    f"VOICE_PLAYBACK_TX Audio Mixer MultiMedia{FE_PLAY}",
]
SWITCHES = [
    "VoiceMMode1 Incall Record Downlink Switch",
    "VoiceMMode1 Incall Record Uplink Switch",
    "VoiceMMode1 Incall Playback Switch",
]
VOICE_ROUTES = ["SLIMBUS_0_RX Voice Mixer VoiceMMode1", "VoiceMMode1 Capture Mixer SLIMBUS_0_TX"]
MIC_MUX = "CDC_IF TX7 MUX"      # slim channel of the bottom microphone in the VoiceCall verb
DEBUG_MODULES = ["q6voice", "q6voice_common", "q6cvs", "q6mvm", "q6cvp"]
PHONE_USER = "mobian"

OUT = None
T0 = time.time()
RESULTS = []


def now():
    return time.strftime("%H:%M:%S", time.gmtime()) + "Z"


def log(msg):
    line = f"[{now()} +{time.time() - T0:6.1f}s] {msg}"
    print(line, flush=True)
    with open(os.path.join(OUT, "test.log"), "a") as f:
        f.write(line + "\n")


def result(probe, verdict, reason):
    line = f"{verdict:8s} {probe}: {reason}"
    RESULTS.append(line)
    log("RESULT " + line)


def mask(text):
    """Mask phone numbers and identifiers: any run of 6+ digits keeps only its last 2."""
    return re.sub(r"\+?\d[\d ]{4,}\d", lambda m: "x" * 6 + re.sub(r"\D", "", m.group(0))[-2:], text)


def run(cmd, timeout=20, user=None, inp=None):
    if user:
        uid = subprocess.run(["id", "-u", user], capture_output=True, text=True).stdout.strip()
        cmd = ["runuser", "-u", user, "--", "env", f"XDG_RUNTIME_DIR=/run/user/{uid}",
               f"DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"] + cmd
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, input=inp)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return 124, "", "timeout"
    except FileNotFoundError:
        return 127, "", "not found"


def save(name, text, masked=False):
    with open(os.path.join(OUT, name), "w") as f:
        f.write(mask(text) if masked else text)


def snapshot(tag, user):
    """A1: nodes, PCMs and mixer state."""
    for name, cmd, u in (
        ("pw-dump.json", ["pw-dump"], user),
        ("wpctl-status.txt", ["wpctl", "status"], user),
        ("pactl-cards.txt", ["pactl", "list", "cards"], user),
        ("amixer-contents.txt", ["amixer", "-c", CARD, "contents"], None),
    ):
        rc, out, err = run(cmd, user=u, timeout=15)
        save(f"a1-{tag}-{name}", out if rc == 0 else f"exit {rc}\n{out}\n{err}")
    text = open("/proc/asound/pcm").read() + "\n"
    base = f"/proc/asound/card{CARD}"
    for d in sorted(os.listdir(base)):
        if d.startswith("pcm"):
            for leaf in ("status", "hw_params"):
                p = f"{base}/{d}/sub0/{leaf}"
                if os.path.exists(p):
                    text += f"== {d} {leaf}\n" + open(p).read()
    save(f"a1-{tag}-pcm.txt", text)


def open_pcms():
    busy = []
    base = f"/proc/asound/card{CARD}"
    for d in sorted(os.listdir(base)):
        p = f"{base}/{d}/sub0/status"
        if d.startswith("pcm") and os.path.exists(p) and "closed" not in open(p).read():
            busy.append(d)
    return busy


def cget(name):
    rc, out, _ = run(["amixer", "-c", CARD, "cget", f"name={name}"])
    m = re.search(r": values=(.*)", out)
    return m.group(1).strip() if rc == 0 and m else None


def cset(name, value):
    rc, out, err = run(["amixer", "-c", CARD, "cset", f"name={name}", str(value)])
    if rc != 0:
        log(f"amixer cset '{name}' {value} failed: {err.strip() or out.strip()}")
    return rc == 0


def mux_get(name):
    rc, out, _ = run(["amixer", "-c", CARD, "cget", f"name={name}"])
    items = dict(re.findall(r"Item #(\d+) '([^']*)'", out))
    m = re.search(r": values=(\d+)", out)
    return items.get(m.group(1)) if m else None


def routes_on_for(fe):
    """Routing controls of one MultiMedia front end that are on (q6routing keeps one back end per front end)."""
    rc, out, _ = run(["amixer", "-c", CARD, "contents"], timeout=30)
    on, name = [], None
    for line in out.splitlines():
        m = re.match(r"numid=\d+,iface=MIXER,name='(.*)'", line)
        if m:
            name = m.group(1)
        elif line.strip() == ": values=on" and name and (
                name.startswith(f"MultiMedia{fe} Mixer ") or name.endswith(f" Audio Mixer MultiMedia{fe}")):
            on.append(name)
    return on


def modem():
    rc, out, _ = run(["mmcli", "-m", "any", "-J"])
    if rc != 0:
        return None
    try:
        return json.loads(out)["modem"]
    except (ValueError, KeyError):
        return None


def modem_line():
    m = modem()
    if not m:
        return "none", "no modem: ModemManager does not answer"
    g = m.get("generic", {})
    state = g.get("state", "?")
    g3 = m.get("3gpp", {})
    tech = ",".join(g.get("access-technologies") or []) or "-"
    if state == "locked":
        return "locked", f"SIM locked ({g.get('unlock-required')}): the owner must enter the SIM PIN on the phone"
    if state in ("registered", "connected"):
        return "ready", f"ready ({g3.get('operator-name')}, {tech})"
    return "notreg", f"not registered (modem state {state}, registration {g3.get('registration-state')}, {tech})"


SIMULATE = {"on": False, "t": 0.0, "fds": []}


def calls():
    if SIMULATE["on"]:
        state = "ringing-in" if time.time() - SIMULATE["t"] < 3 else "active"
        props = {"state": state, "direction": "incoming", "number": "+49 1512 3456789", "audio-port": "--"}
        return [("/simulated/call", props, json.dumps({"call": {"properties": props}}))]
    rc, out, _ = run(["mmcli", "-m", "any", "--voice-list-calls", "-J"])
    try:
        paths = json.loads(out).get("modem.voice.call", [])
    except ValueError:
        return []
    res = []
    for p in paths:
        rc, o, _ = run(["mmcli", "-o", p, "-J"])
        try:
            props = json.loads(o)["call"]["properties"]
        except (ValueError, KeyError):
            continue
        res.append((p, props, o))
    return res


def wav_read(path):
    """Read a WAV even while arecord is still writing it (header sizes are not final yet)."""
    with open(path, "rb") as f:
        data = f.read()
    i = data.find(b"data")
    if i < 0:
        return []
    raw = data[i + 8:]
    raw = raw[:len(raw) // 2 * 2]
    return list(struct.unpack(f"<{len(raw) // 2}h", raw))


def wav_write(path, samples, rate=RATE):
    w = wave.open(path, "w")
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(rate)
    w.writeframes(struct.pack(f"<{len(samples)}h", *samples))
    w.close()


def wav_load(path):
    w = wave.open(path)
    n = w.getnframes()
    d = list(struct.unpack(f"<{n * w.getnchannels()}h", w.readframes(n)))
    w.close()
    return d


def stats(samples, start_s=None, end_s=None):
    if start_s is not None:
        samples = samples[int(max(start_s, 0) * RATE):int(max(end_s, 0) * RATE)]
    n = len(samples)
    if n == 0:
        return {"secs": 0.0, "rms": 0.0, "peak": 0, "active_s": 0.0}
    rms = math.sqrt(sum(x * x for x in samples) / n)
    frame = RATE // 50
    active = 0
    for i in range(0, n - frame + 1, frame):
        fr = samples[i:i + frame]
        if math.sqrt(sum(x * x for x in fr) / frame) > 250:
            active += 1
    return {"secs": round(n / RATE, 2), "rms": round(rms, 1), "peak": max(abs(x) for x in samples),
            "active_s": round(active / 50, 2)}


def play(path, timeout=40):
    t = time.time()
    rc, out, err = run(["aplay", "-q", "-D", PCM_PLAY, path], timeout=timeout)
    if rc != 0:
        log(f"aplay {os.path.basename(path)} exit {rc}: {err.strip()[:200]}")
    return rc, t, time.time()


MARKS = {"n": 0}


def dmesg_mark():
    """Mark "now" in the kernel log by writing a line into it.

    The mark is the line itself, not a clock reading: /proc/uptime and the timestamps printk puts on its lines
    are different clocks (60 ms apart after 8 hours of uptime on this phone), so comparing them dropped the
    first lines after a mark. Returns (token, printk timestamp of the marker line or None).
    """
    MARKS["n"] += 1
    token = f"call-test mark {os.getpid()}-{MARKS['n']}"
    try:
        with open("/dev/kmsg", "w") as f:
            f.write(token + "\n")
    except OSError:
        return token, None
    rc, out, _ = run(["dmesg"], timeout=10)
    for line in reversed(out.splitlines()):
        if token in line:
            m = re.match(r"\[\s*([\d.]+)\]", line)
            return token, float(m.group(1)) if m else None
    return token, None


def dmesg_since(mark):
    """Kernel log lines after a mark from dmesg_mark(), without the Wi-Fi and display noise."""
    token, stamp = mark
    rc, out, _ = run(["dmesg"], timeout=10)
    lines = out.splitlines()
    for i in range(len(lines) - 1, -1, -1):
        if token in lines[i]:
            lines = lines[i + 1:]
            break
    else:
        # the marker line is gone (never written, or pushed out of the ring buffer): fall back to its own
        # printk timestamp, and to the whole buffer if even that is unknown
        if stamp is not None:
            keep = []
            for line in lines:
                m = re.match(r"\[\s*([\d.]+)\]", line)
                if m and float(m.group(1)) >= stamp:
                    keep.append(line)
            lines = keep
    return [l for l in lines if not re.search(r"ath10k|wlan0|dpu|vblank|call-test mark", l)]


def dyndbg(on):
    for m in DEBUG_MODULES:
        try:
            with open("/sys/kernel/debug/dynamic_debug/control", "w") as f:
                f.write(f"module {m} {'+p' if on else '-p'}\n")
        except OSError:
            pass


def main():
    global OUT
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--prompts", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "prompts"))
    ap.add_argument("--auto-answer", action="store_true", help="accept the incoming call through ModemManager")
    ap.add_argument("--ring-secs", type=float, default=4.0, help="with --auto-answer: let it ring this long first")
    ap.add_argument("--wait", type=int, default=900, help="seconds to wait for the call to become active")
    ap.add_argument("--listen-secs", type=float, default=14.0)
    ap.add_argument("--dry-run", action="store_true", help="no call expected: run what can run, then stop")
    ap.add_argument("--no-hangup", action="store_true")
    ap.add_argument("--simulate", action="store_true",
                    help="self-test of the LIVE code path without a call: pretends a call became active and "
                         "holds VoiceMMode1 open itself; the taps carry silence, so A2/A3 must report FAIL")
    args = ap.parse_args()
    OUT = args.out
    os.makedirs(OUT, exist_ok=True)
    log(f"call-audio test, {'DRY RUN' if args.dry_run else 'LIVE'}, auto-answer={args.auto_answer}, out={OUT}")

    saved = {}
    restore_routes = []
    procs = []
    mark = dmesg_mark()
    mic_mux_before = None
    call_path = None
    answered_by_us = False

    def cleanup():
        for p in procs:
            if p.poll() is None:
                p.send_signal(signal.SIGINT)
        for p in procs:
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
        for fd in SIMULATE["fds"]:
            os.close(fd)
        SIMULATE["fds"] = []
        SIMULATE["on"] = False
        if mic_mux_before and mux_get(MIC_MUX) != mic_mux_before:
            cset(MIC_MUX, mic_mux_before)
            log(f"microphone path restored: {MIC_MUX} = {mic_mux_before}")
        run(["busctl", "--user", "call", "org.mobian_project.CallAudio", "/org/mobian_project/CallAudio",
             "org.mobian_project.CallAudio", "MuteMic", "b", "false"], user=PHONE_USER, timeout=5)
        for name in SWITCHES:
            if saved.get(name) == "off":
                cset(name, "off")
        for name in ROUTES:
            if saved.get(name) == "off":
                # on first: the phone's own profile switch may have taken the front end back meanwhile, and
                # "off" only disconnects the path of the back end that currently owns the front end
                cset(name, "on")
                cset(name, "off")
        for name in restore_routes:
            cset(name, "on")
        for name, val in saved.items():
            if name in VOICE_ROUTES and val == "off":
                cset(name, "off")
        dyndbg(False)

    try:
        # ---- P0: the patched modules
        missing = [n for n in ROUTES + SWITCHES if cget(n) is None]
        if missing:
            result("P0 modules", "FAIL", f"patched sound modules not loaded, control missing: {missing[0]}")
            return 2
        result("P0 modules", "PASS", "patched sound modules loaded (in-call record/playback controls present)")

        # ---- P1: the modem
        mstate, mline = modem_line()
        result("P1 modem", "PASS" if mstate == "ready" else "FAIL", mline)

        # ---- P2: who has the sound card (signed in or greeter)
        holders = set()
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                for fd in os.listdir(f"/proc/{pid}/fd"):
                    if os.readlink(f"/proc/{pid}/fd/{fd}").startswith("/dev/snd/"):
                        st = os.stat(f"/proc/{pid}")
                        holders.add((open(f"/proc/{pid}/comm").read().strip(), st.st_uid))
            except OSError:
                continue
        rc, uid_s, _ = run(["id", "-u", PHONE_USER])
        phone_uid = int(uid_s.strip() or 0)
        signed_in = any(uid == phone_uid for _, uid in holders)
        who = ", ".join(sorted(f"{c}(uid {u})" for c, u in holders)) or "nobody"
        if signed_in:
            result("P2 session", "PASS", f"{PHONE_USER} is signed in and its PipeWire has the sound card ({who})")
        else:
            result("P2 session", "WARN", f"{PHONE_USER} is NOT signed in (screen PIN not entered): the sound card is "
                   f"held by {who}; nothing rings and nobody can tap Answer; the test still runs with --auto-answer")
        pw_user = PHONE_USER if signed_in else None

        # ---- A1/A4/A6 idle
        snapshot("idle", pw_user or PHONE_USER)
        rc, ctl, _ = run(["amixer", "-c", CARD, "controls"])
        voice_ctl = [l for l in ctl.splitlines() if re.search(r"(?i)voice|incall|VOICE_", l)]
        dais = open("/sys/kernel/debug/asoc/dais").read() if os.path.exists("/sys/kernel/debug/asoc/dais") else ""
        save("a4-controls.txt", "\n".join(voice_ctl) + "\n== dais\n" + dais)
        result("A4 DSP taps", "PASS", f"{len(voice_ctl)} voice controls; DAIs VOICE_RECORD_RX/TX, VOICE_PLAYBACK_TX "
               + ("present" if "VOICE_PLAYBACK_TX" in dais else "NOT in debugfs list"))
        rc, out, _ = run(["mmcli", "-m", "any", "-J"])
        save("a6-idle-modem.json", out, masked=True)
        rc, out, _ = run(["mmcli", "-i", "any", "-J"])
        try:
            em = json.loads(out)["sim"]["properties"].get("emergency-numbers")
        except (ValueError, KeyError):
            em = "unreadable"
        save("a6-idle-sim-emergency-numbers.txt", f"{em}\n")
        rc, out, _ = run(["mmcli", "-m", "any", "--voice-list-calls"])
        save("a6-idle-calls.txt", out, masked=True)

        # ---- A5: callaudiod traffic for the whole test
        # run busctl itself as the phone user (no wrapper process), so stopping it leaves nothing behind
        mon = subprocess.Popen(
            ["busctl", "--user", "monitor", "org.mobian_project.CallAudio"],
            user=PHONE_USER, group=PHONE_USER, extra_groups=[],
            env={"XDG_RUNTIME_DIR": f"/run/user/{phone_uid}", "PATH": "/usr/bin:/bin",
                 "DBUS_SESSION_BUS_ADDRESS": f"unix:path=/run/user/{phone_uid}/bus"},
            stdout=open(os.path.join(OUT, "a5-callaudiod-monitor.raw"), "w"), stderr=subprocess.STDOUT)
        procs.append(mon)
        rc, out, err = run(["busctl", "--user", "get-property", "org.mobian_project.CallAudio",
                            "/org/mobian_project/CallAudio", "org.mobian_project.CallAudio", "AudioMode"],
                           user=PHONE_USER, timeout=8)
        callaudiod_ok = rc == 0
        log(f"callaudiod idle AudioMode: {out.strip() or err.strip()}")

        # ---- arm: routes and switches
        dyndbg(True)
        for name in ROUTES + SWITCHES + VOICE_ROUTES:
            saved[name] = cget(name)
        for fe, mine in ((FE_RX, ROUTES[0]), (FE_TX, ROUTES[1]), (FE_PLAY, ROUTES[2])):
            for name in routes_on_for(fe):
                if name != mine:
                    restore_routes.append(name)
        if restore_routes:
            log(f"front ends in use by another route (restored after the test): {restore_routes}")
        busy = [d for d in open_pcms() if d in (f"pcm{FE_RX - 1}c", f"pcm{FE_TX - 1}c", f"pcm{FE_PLAY - 1}p")]
        if busy:
            result("ARM", "FAIL", f"PCM in use by another program: {busy}")
            return 2
        # q6routing keeps ONE back end per front end. Switch the other routes of our three front ends off
        # first (while they are still the front end's back end, so the path is really disconnected), then ours on.
        for name in restore_routes:
            cset(name, "off")
        ok = all(cset(n, "on") for n in ROUTES + SWITCHES)
        result("ARM", "PASS" if ok else "FAIL", "routes MultiMedia4->VOICE_PLAYBACK_TX, MultiMedia5<-VOICE_RECORD_TX, "
               "MultiMedia6<-VOICE_RECORD_RX and the three VoiceMMode1 Incall switches are on")
        if not ok:
            return 2

        # ---- dry run: everything that needs no call
        if args.dry_run:
            sil = os.path.join(OUT, "dry-silence.wav")
            wav_write(sil, [0] * RATE)
            rc_p, _, _ = play(sil)
            recs = {}
            for tag, pcm in (("downlink", PCM_RX), ("uplink-tap", PCM_TX)):
                f = os.path.join(OUT, f"dry-{tag}.wav")
                rc, _, err = run(["arecord", "-q", "-D", pcm, "-f", "S16_LE", "-r", str(RATE), "-c", "1", "-d", "1", f])
                recs[tag] = (rc, len(wav_read(f)) if rc == 0 else 0, err.strip()[:160])
            for tag, (rc, n, err) in recs.items():
                result(f"DRY {tag} stream", "PASS" if rc == 0 and n >= RATE * 0.9 else "FAIL",
                       f"{n} frames in 1 s at {RATE} Hz without a call (silence expected)" if rc == 0 else f"arecord: {err}")
            result("DRY playback stream", "PASS" if rc_p == 0 else "FAIL",
                   "1 s of silence accepted by VOICE_PLAYBACK_TX without a call" if rc_p == 0 else "aplay failed")
            # voice stream commands: hold VoiceMMode1 open like q6voiced does in a call
            if not calls():
                for n in VOICE_ROUTES:
                    if cget(n) != "on":
                        cset(n, "on")
                m2 = dmesg_mark()
                try:
                    fp = os.open(f"/dev/snd/pcmC{CARD}D6p", os.O_RDWR)
                    fc = os.open(f"/dev/snd/pcmC{CARD}D6c", os.O_RDWR)
                    time.sleep(1.5)
                    os.close(fp)
                    os.close(fc)
                    time.sleep(0.5)
                    lines = dmesg_since(m2)
                    save("dry-voice-stream-dmesg.txt", "\n".join(lines) + "\n")
                    st = {op: re.search(rf"basic result: opcode {op}, status: (0x[0-9a-f]+)", "\n".join(lines))
                          for op in ("0x11140", "0x112be", "0x112bd")}
                    good = all(m and m.group(1) == "0x0" for m in st.values())
                    desc = ", ".join(f"{n} {st[o].group(1) if st[o] else 'no reply'}" for n, o in
                                     (("attach to stream", "0x11140"), ("record start", "0x112be"),
                                      ("playback start", "0x112bd")))
                    result("DRY voice stream commands", "PASS" if good else "FAIL", f"DSP status: {desc}")
                except OSError as e:
                    result("DRY voice stream commands", "FAIL", f"cannot open VoiceMMode1: {e}")
            else:
                result("DRY voice stream commands", "SKIP", "a call exists")
            log("dry run: waiting 15 s for a call (none expected)")
            t_end = time.time() + 15
            got = False
            while time.time() < t_end:
                if calls():
                    got = True
                    break
                time.sleep(1)
            for p in ("A1 in call", "A2 caller's voice -> phone process", "A3 phone process -> caller",
                      "A5 callaudiod", "A6 call"):
                result(p, "WAITING", "waiting for a call: none within 15 s (dry run, as expected)" if not got
                       else "a call appeared during the dry run: not touched")
            return 0

        if args.simulate:
            SIMULATE.update(on=True, t=time.time())
            log("SIMULATION: no real call; a pretended call becomes active in 3 s")

        # ---- wait for the call
        log(f"WAITING FOR THE CALL (up to {args.wait} s). Modem: {mline}")
        deadline = time.time() + args.wait
        seen_ringing = None
        last_note = 0
        active = None
        mm_log = open(os.path.join(OUT, "a6-call-states.txt"), "a")
        last_state = None
        while time.time() < deadline:
            cs = calls()
            if not cs or all(c[1].get("state") == "terminated" for c in cs) and seen_ringing is None:
                if time.time() - last_note > 30:
                    last_note = time.time()
                    mstate, mline = modem_line()
                    log(f"no call yet; modem: {mline}")
                time.sleep(0.5)
                continue
            # a terminated call can stay in the list for a while: take the live one if there is one
            live = [c for c in cs if c[1].get("state") != "terminated"]
            path, props, raw = (live or cs)[0]
            state = props.get("state")
            if state != last_state:
                last_state = state
                line = f"{now()} {path} state={state} direction={props.get('direction')} number={mask(str(props.get('number')))}"
                mm_log.write(line + "\n")
                mm_log.flush()
                log("call: " + line)
            call_path = path
            if state == "ringing-in":
                if seen_ringing is None:
                    seen_ringing = time.time()
                    save("a6-ringing-call.json", raw, masked=True)
                if args.auto_answer and not answered_by_us and time.time() - seen_ringing >= args.ring_secs:
                    rc, out, err = run(["mmcli", "-o", path, "--accept"])
                    answered_by_us = rc == 0
                    log(f"auto-answer through ModemManager: {'accepted' if rc == 0 else 'FAILED ' + err.strip()}")
            elif state == "active":
                active = (path, props, raw)
                break
            elif state in ("terminated",):
                log("call ended before it became active")
                call_path = None
                last_state = None
                seen_ringing = None
            time.sleep(0.3)
        if not active:
            why = "no call arrived" if seen_ringing is None else "the call rang but was never answered"
            for p in ("A1 in call", "A2 caller's voice -> phone process", "A3 phone process -> caller"):
                result(p, "FAIL", f"{why} within {args.wait} s; modem: {modem_line()[1]}")
            return 3

        t_active = time.time()
        path, props, raw = active
        if args.simulate:
            for n in VOICE_ROUTES:
                if cget(n) != "on":
                    cset(n, "on")
        save("a6-active-call.json", raw, masked=True)
        direction = props.get("direction")
        log(f"CALL ACTIVE ({direction}), answered by {'this test' if answered_by_us else 'the person / the phone UI'}")

        # ---- let the phone's own call audio come up (callaudiod profile switch, q6voiced opens VoiceMMode1)
        voice_up = False
        t_wait = time.time() + 6
        while time.time() < t_wait:
            if "pcm6p" in open_pcms() and "pcm6c" in open_pcms():
                voice_up = True
                break
            time.sleep(0.25)
        fixed_routes = []
        if not voice_up:
            for n in VOICE_ROUTES:
                if cget(n) != "on":
                    cset(n, "on")
                    fixed_routes.append(n)
            log(f"VoiceMMode1 not open {time.time() - t_active:.1f} s after active; voice routes set by the test: {fixed_routes}")
            t_wait = time.time() + 4
            while time.time() < t_wait and not voice_up:
                voice_up = "pcm6p" in open_pcms() and "pcm6c" in open_pcms()
                time.sleep(0.25)
        voice_by = "q6voiced"
        if not voice_up:
            # last resort: start the DSP voice path the way q6voiced would, so the test can still measure
            try:
                SIMULATE["fds"] = [os.open(f"/dev/snd/pcmC{CARD}D6p", os.O_RDWR),
                                   os.open(f"/dev/snd/pcmC{CARD}D6c", os.O_RDWR)]
                voice_up, voice_by = True, "THIS TEST (q6voiced did not open it: a normal call would have no audio)"
            except OSError as e:
                log(f"could not open VoiceMMode1 either: {e}")
        time.sleep(0.7)
        m = modem() or {}
        tech = ",".join(m.get("generic", {}).get("access-technologies") or []) or "-"
        if "lte" in tech:
            bearer = "VoLTE (the modem stays on LTE in the call)"
        elif tech == "-":
            bearer = "unknown (the modem reports no access technology)"
        else:
            bearer = f"circuit switched fallback (access technology in the call: {tech})"
        rc, out, _ = run(["mmcli", "-m", "any", "-J"])
        save("a6-incall-modem.json", out, masked=True)
        result("A6 call", "PASS", f"call active, direction {direction}, bearer: {bearer}; audio port in the call object: "
               f"{props.get('audio-port') or 'none'}; VoiceMMode1 PCM {'open by ' + voice_by if voice_up else 'NOT open'}")

        # ---- the DSP must have taken the record and playback commands for this call
        def stream_status():
            text = "\n".join(dmesg_since(mark))
            st = {}
            for label, op in (("record start", "0x112be"), ("playback start", "0x112bd")):
                found = re.findall(rf"basic result: opcode {op}, status: (0x[0-9a-f]+)", text)
                st[label] = found[-1] if found else "no reply"
            return st, text.count("failed to")
        st, nfail = stream_status()
        for attempt in (1, 2, 3):
            if all(v == "0x0" for v in st.values()):
                break
            log(f"in-call commands after call start: {st}; switching them off and on (attempt {attempt})")
            for n in SWITCHES:
                cset(n, "off")
            time.sleep(0.3)
            for n in SWITCHES:
                cset(n, "on")
            time.sleep(0.7)
            st, nfail = stream_status()
        result("DSP in-call commands", "PASS" if all(v == "0x0" for v in st.values()) else "FAIL",
               f"record start status {st['record start']}, playback start status {st['playback start']} (0x0 = accepted)")

        rc, out, err = run(["busctl", "--user", "get-property", "org.mobian_project.CallAudio",
                            "/org/mobian_project/CallAudio", "org.mobian_project.CallAudio", "AudioMode"],
                           user=PHONE_USER, timeout=8)
        mode = out.strip() or err.strip()
        result("A5 callaudiod", "PASS" if out.strip().endswith("1") else "WARN",
               f"AudioMode in call: {mode} (1 = call); voice routes set by "
               f"{'the test (callaudiod did not)' if fixed_routes else 'the phone itself'}")
        incall_open = open_pcms()

        # ---- mute the phone's microphone: callaudiod (as the product would) and at the codec (certain)
        rc, out, err = run(["busctl", "--user", "call", "org.mobian_project.CallAudio", "/org/mobian_project/CallAudio",
                            "org.mobian_project.CallAudio", "MuteMic", "b", "true"], user=PHONE_USER, timeout=8)
        ca_mute = f"callaudiod MuteMic -> {out.strip() or err.strip()}"
        mic_mux_before = mux_get(MIC_MUX)
        hard = cset(MIC_MUX, "ZERO")
        log(f"microphone muted: {ca_mute}; codec {MIC_MUX} {mic_mux_before} -> {mux_get(MIC_MUX)}")

        # ---- captures for the whole call
        f_rx = os.path.join(OUT, "a2-downlink-caller-voice.wav")
        f_tx = os.path.join(OUT, "a3-uplink-tap.wav")
        t_cap = time.time()
        for f, pcm in ((f_rx, PCM_RX), (f_tx, PCM_TX)):
            procs.append(subprocess.Popen(["arecord", "-q", "-D", pcm, "-f", "S16_LE", "-r", str(RATE), "-c", "1", f],
                                          stderr=open(f + ".err", "w")))
        time.sleep(1.0)
        dead = [p.args[3] for p in procs[1:] if p.poll() is not None]
        if dead:
            log(f"capture did not start on {dead}: {open(f_rx + '.err').read().strip()} {open(f_tx + '.err').read().strip()}")

        def rel(t):
            return t - t_cap

        # ---- prompt 1: say a number nobody knew before, then count
        d1, d2 = random.randint(0, 9), random.randint(0, 9)
        save("a3-secret-number.txt", f"{d1} {d2}\n")
        seq = ["intro", "saynum", f"digit{d1}", f"digit{d2}", f"digit{d1}", f"digit{d2}", "andcount", "beep"]
        p1 = []
        for s in seq:
            p1 += wav_load(os.path.join(args.prompts, s + ".wav"))
        f_p1 = os.path.join(OUT, "a3-prompt1-played.wav")
        wav_write(f_p1, p1)
        log(f"PLAY prompt 1 into the call ({len(p1) / RATE:.1f} s): asks the caller to say the number {d1} {d2} and count to ten")
        rc1, p1_start, p1_end = play(f_p1)
        log(f"LISTEN {args.listen_secs:.0f} s: the caller speaks now")
        l_start = time.time()
        # A1 in call, taken while the caller speaks (it must not delay the prompt)
        snapshot("incall", pw_user or PHONE_USER)
        rc, wp, _ = run(["wpctl", "status"], user=pw_user or PHONE_USER)
        audio = wp.split("Video")[0] if rc == 0 else ""
        nodes = "; ".join(re.sub(r"^[^0-9]*", "", l).strip() for l in audio.splitlines()
                          if re.search(r"\d+\. ", l) and "Built-in" in l)
        result("A1 in call", "PASS" if voice_up else "FAIL",
               f"PCMs open when the call became active: {', '.join(incall_open) or 'none'}; PipeWire audio nodes "
               f"in call: {nodes[:300] or 'none visible to ' + (pw_user or PHONE_USER)}. No PipeWire node carries "
               "the call: its audio is only on the DSP taps opened by this test")
        time.sleep(max(0.0, args.listen_secs - (time.time() - l_start)))
        l_end = time.time()

        # ---- prompt 2 + replay of what the caller just said
        rx = wav_read(f_rx)
        seg = rx[int(rel(l_start) * RATE):int(rel(l_end) * RATE)]
        f_seg = os.path.join(OUT, "a2-caller-voice-listen-window.wav")
        wav_write(f_seg, seg)
        s_listen = stats(seg)
        log(f"captured in the listen window: {s_listen}")
        rc2, _, _ = play(os.path.join(args.prompts, "thanks.wav"))
        log("PLAY the caller's own voice back into the call")
        rc3, r_start, r_end = play(f_seg)
        rc4, c_start, c_end = play(os.path.join(args.prompts, "closing.wav"))
        time.sleep(0.5)

        # ---- hang up
        if not args.no_hangup and not args.simulate:
            rc, out, err = run(["mmcli", "-o", path, "--hangup"])
            log(f"hang up: {'done' if rc == 0 else err.strip()}")
        time.sleep(1.0)
        for p in procs[1:]:
            if p.poll() is None:
                p.send_signal(signal.SIGINT)
        for p in procs[1:]:
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()

        # ---- verdicts
        rx = wav_read(f_rx)
        tx = wav_read(f_tx)
        s_rx_all = stats(rx)
        s_tx_p1 = stats(tx, rel(p1_start), rel(p1_end))
        s_tx_listen = stats(tx, rel(l_start) + 0.5, rel(l_end) - 0.5)
        s_rx_p1 = stats(rx, rel(p1_start), rel(p1_end))
        s_tx_replay = stats(tx, rel(r_start), rel(r_end))
        save("analysis.json", json.dumps({
            "rate": RATE, "downlink_all": s_rx_all, "downlink_listen_window": s_listen,
            "downlink_during_prompt1": s_rx_p1, "uplink_during_prompt1": s_tx_p1,
            "uplink_listen_window": s_tx_listen, "uplink_during_replay": s_tx_replay,
            "windows_s": {"prompt1": [rel(p1_start), rel(p1_end)], "listen": [rel(l_start), rel(l_end)],
                          "replay": [rel(r_start), rel(r_end)], "closing": [rel(c_start), rel(c_end)]},
            "aplay_exit": [rc1, rc2, rc3, rc4], "secret_number": [d1, d2], "bearer": bearer,
            "mic_mute": {"callaudiod": ca_mute, "codec_mux_before": mic_mux_before, "codec_mux_set_zero": hard},
        }, indent=1))

        if len(rx) < RATE:
            result("A2 caller's voice -> phone process", "FAIL",
                   f"the downlink capture delivered no frames: {open(f_rx + '.err').read().strip()[:200]}")
        elif s_listen["active_s"] >= 1.5:
            result("A2 caller's voice -> phone process", "PASS",
                   f"{s_listen['active_s']} s of speech-level audio in the {s_listen['secs']} s listen window "
                   f"(rms {s_listen['rms']}, peak {s_listen['peak']}), microphone muted. Listen to "
                   f"a2-caller-voice-listen-window.wav: it must be the caller saying {d1} {d2} and counting")
        elif s_rx_all["peak"] == 0:
            result("A2 caller's voice -> phone process", "FAIL",
                   "the downlink tap delivered frames but pure digital silence: the DSP is not copying the call to "
                   "VOICE_RECORD_RX (see dmesg.txt for the record start status)")
        else:
            result("A2 caller's voice -> phone process", "FAIL",
                   f"only {s_listen['active_s']} s of speech-level audio in the listen window (rms {s_listen['rms']}, "
                   f"peak {s_listen['peak']}): the caller did not speak, or did not hear the prompt, or the tap is weak")

        if rc1 != 0:
            result("A3 phone process -> caller", "FAIL", "the playback stream into VOICE_PLAYBACK_TX failed (aplay error)")
        elif s_tx_p1["active_s"] >= 2.0:
            result("A3 phone process -> caller", "PASS(local)",
                   f"the uplink tap (what the DSP sends to the network) carries the prompt: {s_tx_p1['active_s']} s "
                   f"of speech-level audio during the prompt (rms {s_tx_p1['rms']}). FINAL proof = the caller: did he "
                   f"hear the voice, say {d1} {d2}, and hear his own voice? If A2's WAV has him saying {d1} {d2}, "
                   f"he heard it: nobody knew that number before the call")
        elif len(tx) < RATE:
            result("A3 phone process -> caller", "UNKNOWN",
                   "playback ran, but the uplink tap delivered no frames; only the caller's report can tell")
        else:
            result("A3 phone process -> caller", "FAIL",
                   f"playback ran but the uplink tap shows no prompt (rms {s_tx_p1['rms']}, peak {s_tx_p1['peak']}): "
                   "the DSP is not mixing VOICE_PLAYBACK_TX into the call (see dmesg.txt for the playback start status)")

        if len(tx) >= RATE:
            quiet = s_tx_listen["active_s"] < 0.3
            result("MIC muted", "PASS" if quiet else "FAIL",
                   f"uplink tap while nothing was played: rms {s_tx_listen['rms']}, peak {s_tx_listen['peak']}, "
                   f"{s_tx_listen['active_s']} s speech-level" + ("" if quiet else ": the microphone still reaches the call"))
        result("ECHO of the prompt in the downlink", "INFO",
               f"downlink while the prompt played: rms {s_rx_p1['rms']}, {s_rx_p1['active_s']} s speech-level "
               "(matters for barge-in; 0 = no line echo)")
        return 0
    finally:
        cleanup()
        try:
            lines = dmesg_since(mark)
            save("dmesg.txt", "\n".join(lines) + "\n")
            raw = os.path.join(OUT, "a5-callaudiod-monitor.raw")
            if os.path.exists(raw):
                save("a5-callaudiod-monitor.txt", open(raw, errors="replace").read(), masked=True)
                os.remove(raw)
            if call_path:
                rc, out, _ = run(["mmcli", "-m", "any", "--voice-list-calls"])
                save("a6-after-calls.txt", out, masked=True)
            snapshot("after", PHONE_USER)
        except Exception as e:  # evidence collection must not hide the verdicts
            log(f"evidence collection problem: {e}")
        with open(os.path.join(OUT, "result.txt"), "w") as f:
            f.write("\n".join(RESULTS) + "\n")
        print("==== RESULT ====", flush=True)
        for line in RESULTS:
            print(line, flush=True)
        print("==== END ====", flush=True)


if __name__ == "__main__":
    sys.exit(main() or 0)
