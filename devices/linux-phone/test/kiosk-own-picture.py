# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Runs inside phoc (kiosk-own-picture-in-container.sh). Draws the display program's own picture as a phone shows it and looks
at the glass: every part has the place and colour of the real call screen, and nothing else is there."""
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import time

import gi

for name, version in (("Gdk", "3.0"), ("Gtk", "3.0"), ("GtkLayerShell", "0.1")):
    gi.require_version(name, version)
from gi.repository import GLib, Gtk, GtkLayerShell as Layer
from PIL import Image, ImageChops

LOCKDOWN = pathlib.Path(__file__).resolve().parent.parent / "bundle/lockdown"
sys.path.insert(0, str(LOCKDOWN))
import kiosk_own_picture as own

LOOK = json.loads(own.LOOK_PATH.read_text())
PICTURES = pathlib.Path("/pictures")
WIDTH, HEIGHT, STATUS, SCALE = 412, 869, 32, 2
CALL = {"id": "c1", "modem_call": "0", "name": "Anna Example", "number": "+358401234567", "card": "Incoming call", "answered_at_ms": None}
failed = False


def check(what, passed, seen=""):
    global failed
    failed |= not passed
    print("PASS" if passed else "FAIL", what, "" if passed else seen, flush=True)


def turn(secs):
    """Lets GTK work for so long."""
    GLib.timeout_add(int(secs * 1000), Gtk.main_quit)
    Gtk.main()


def glass(name):
    turn(0.4)
    path = pathlib.Path(f"{name}.png")
    subprocess.run(["grim", str(path)], check=True, timeout=10)
    if PICTURES.is_dir():
        shutil.copy(path, PICTURES / f"own-{name}.png")
    return Image.open(path).convert("RGB")


def rgb(colour):
    return tuple(int(part) for part in colour[4:-1].split(", "))


def place(box, letters=32):
    """`letters` is the size of the name's letters: a long name makes them smaller, and what is below it moves up."""
    return {edge: (a * WIDTH + b * HEIGHT + c * STATUS + d * letters + e) * SCALE for edge, (a, b, c, d, e) in box.items()}


def ink(picture, box):
    """Where in this place there is something else than the ground."""
    left, top = round(box["x"]), round(box["y"])
    part = picture.crop((left, top, round(box["x"] + box["width"]), round(box["y"] + box["height"])))
    return ImageChops.difference(part, Image.new("RGB", part.size, part.getpixel((0, 0)))).convert("L").point(lambda grey: 255 * (grey > 40)).getbbox()


def near(one, other):
    return all(abs(a - b) <= 2 for a, b in zip(one, other))


def parts_in_place(what, picture, screen, base):
    """Each filled part: its colour just inside its left and right edges, the ground just outside."""
    ground = rgb(LOOK[screen]["ground"][base]["background"])
    for part, look in LOOK[screen].items():
        if "box" not in look or not look[base].get("background", "rgba").startswith("rgb("):
            continue
        box, fill = place(look["box"]), rgb(look[base]["background"])
        middle = box["y"] + box["height"] / 2
        seen = [picture.getpixel((round(x), round(middle))) for x in (box["x"] - 4, box["x"] + 5, box["x"] + box["width"] - 6, box["x"] + box["width"] + 3)]
        check(f"{what}: {part}", all(map(near, seen, (ground, fill, fill, ground))), seen)
    check(f"{what}: the ground", near(picture.getpixel((WIDTH, HEIGHT)), ground), picture.getpixel((WIDTH, HEIGHT)))


window = Gtk.Window()
Layer.init_for_window(window)
Layer.set_layer(window, Layer.Layer.OVERLAY)
for edge in (Layer.Edge.TOP, Layer.Edge.BOTTOM, Layer.Edge.LEFT, Layer.Edge.RIGHT):
    Layer.set_anchor(window, edge, True)
window.show()
turn(0.3)
pressed = []
kernel_listens = True
picture = own.OwnPicture(window, lambda *press: pressed.append(press) or kernel_listens, status_height=STATUS)


def button(text):
    return next(child for child in picture._box.get_children() if isinstance(child, Gtk.Button) and (child.get_label() or "") == text)


def press(text):
    if button(text).get_sensitive():
        button(text).clicked()


for base in ("light", "dark"):
    dark = base == "dark"
    picture.show(ringing=True, call=CALL, dark=dark)
    parts_in_place(f"ringing, {base}", glass(f"ringing-{base}"), "ringing", base)
    answered = {**CALL, "card": None, "answered_at_ms": round((time.time() - 72) * 1000)}
    picture.show(ringing=False, call=answered, dark=dark)
    turn(own.HANG_UP_AFTER_SECS)
    parts_in_place(f"answered, {base}", glass(f"answered-{base}"), "answered", base)
    picture.show(ringing=False, call=None, dark=dark)
    parts_in_place(f"no call, {base}", glass(f"locked-{base}"), "locked", base)

for what, call in (("the kernel has not said who calls", None), ("the kernel has no card for the call yet", {**CALL, "card": None})):
    picture.show(ringing=True, call=call, dark=False)
    parts_in_place(f"{what}: the clock", glass("not-yet"), "locked", "light")
    check(f"{what}: no call that nobody can take", "name" not in picture._labels, picture._labels.keys())
picture.show(ringing=True, call=CALL, dark=False)
check("name and buttons come together", picture._labels["name"].get_text() == "Anna Example" and button("Answer").get_sensitive() and button("Decline").get_sensitive())
picture.show(ringing=True, call={**CALL, "card": None}, dark=False)
check("after a choice the call stays, and its buttons wait", picture._labels["name"].get_text() == "Anna Example" and not button("Answer").get_sensitive())

picture.show(ringing=True, call={**CALL, "name": None, "number": None}, dark=False)
said = [picture._labels[part].get_text() for part in ("name", "status")]
check("a caller who hides the number", said == ["Unknown caller", "Incoming call"], said)
glass("hidden")
picture.show(ringing=True, call={**CALL, "name": None}, dark=False)
glass("number")
check("a caller without a name: the number", picture._labels["name"].get_text() == "+358 401 234567", picture._labels["name"].get_text())

# The same names as in the pictures of the page (apps/ui/phone-call-look.mjs).
for screen in ("ringing", "answered"):
    look = LOOK[screen]
    call = {**CALL, "answered_at_ms": round((time.time() - 72) * 1000) if screen == "answered" else None}
    for name, picture_name, cut in (("Maximiliane von Hohenstein", "long", False), ("Maximiliane Alexandra von Hohenstein-Example", "longest", True)):
        picture.show(ringing=screen == "ringing", call={**call, "name": name}, dark=False)
        seen = glass(f"{screen}-light-{picture_name}")
        letters = {part: label.get_style_context().get_property("font-size", Gtk.StateFlags.NORMAL) for part, label in picture._labels.items()}
        what = f"{screen}, {picture_name} name"
        size = letters["name"]
        check(f"{what}: the size of its letters", abs(size - look["name"]["smallest"]) < 0.01 if cut else look["name"]["smallest"] < size < look["name"]["largest"], size)
        check(f"{what}: cut only at the smallest size", picture._labels["name"].get_layout().is_ellipsized() == cut)
        box = place(look["name"]["box"], size)
        left, _top, right, _bottom = ink(seen, box)
        check(f"{what}: from edge to edge", left <= 10 and -40 <= right - box["width"] <= 0, (left, right, box["width"]))
        box = place(look["status"]["box"], size)
        _left, top, _right, bottom = ink(seen, {**box, "y": box["y"] - 8, "height": box["height"] + 16})
        check(f"{what}: the line below it", 8 <= top and bottom <= box["height"] + 8, (top, bottom, box["height"]))
        check(f"{what}: the other letters stay", letters["status"] == 14, letters)

picture.show(ringing=True, call=CALL, dark=False)
turn(0.1)
press("Answer")
press("Answer")
check("Answer counts once", pressed == [("answer", "c1")], pressed)
check("Decline stays active while connecting", not button("Answer").get_sensitive() and button("Decline").get_sensitive())
press("Decline")
check("tapping Decline while connecting hangs up and shows Ending call…", pressed == [("answer", "c1"), ("hang_up", "c1")] and picture._labels["status"].get_text() == own.ENDING_CALL, (pressed, picture._labels["status"].get_text()))
picture.show(ringing=False, call=None, dark=False)
pressed.clear()
picture.show(ringing=True, call={**CALL, "card": "The call could not be answered"}, dark=False)
turn(0.1)
check("a failure is said", picture._labels["status"].get_text() == "The call could not be answered")
press("Decline")
check("and the buttons are back", pressed == [("decline", "c1")], pressed)
kernel_listens = False
picture.show(ringing=True, call=CALL, dark=False)
turn(0.1)
press("Answer")
check("without a kernel the picture says so", picture._labels["status"].get_text() == own.NO_KERNEL)
check("and the buttons stay", button("Answer").get_sensitive())
kernel_listens = True
picture.show(ringing=True, call=CALL, dark=False)
check("the kernel is back: the card's words again", picture._labels["status"].get_text() == "Incoming call", picture._labels["status"].get_text())
press("Answer")
check("Answer waits while Decline stays active", not button("Answer").get_sensitive() and button("Decline").get_sensitive())
picture.show(ringing=True, call=CALL, dark=False)
check("a choice that did not go through brings the buttons back, also with the same words", button("Answer").get_sensitive() and button("Decline").get_sensitive())
pressed.clear()
running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
picture.show(ringing=False, call=running, dark=False)
press("")
check("Hang up works immediately with no dead window", pressed == [("hang_up", "c1")] and picture._labels["status"].get_text() == own.ENDING_CALL, (pressed, picture._labels["status"].get_text()))
press("")
check("Hang up counts once while ending", pressed == [("hang_up", "c1")], pressed)
picture.show(ringing=False, call=running, dark=False)
check("Ending call… stays if the call is still present", picture._labels["status"].get_text() == own.ENDING_CALL, picture._labels["status"].get_text())
turn(own.ENDING_RETRY_SECS + 0.15)
check("failed hang-up retries automatically", len(pressed) >= 2 and picture._labels["status"].get_text() == own.ENDING_CALL, (pressed, picture._labels["status"].get_text()))
picture.show(ringing=False, call=None, dark=False)
pressed.clear()
picture.show(ringing=False, call=running, dark=False)
kernel_listens = False
press("")
turn(1.2)
check("without a kernel an answered call says so, and keeps saying it", picture._labels["status"].get_text() == own.NO_KERNEL, picture._labels["status"].get_text())
kernel_listens = True
turn(own.ENDING_RETRY_SECS + 0.15)
check("when the kernel comes back the remembered hang-up fires automatically", ("hang_up", "c1") in pressed and picture._labels["status"].get_text() == own.ENDING_CALL, (pressed, picture._labels["status"].get_text()))
picture.hide()
check("nothing is left", window.get_child() is None)
print("end", flush=True)
sys.stdout.flush()
os._exit(failed)
