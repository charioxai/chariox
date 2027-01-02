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


def place(box, second_line=0):
    """`second_line` is 1 for a name that takes two lines: everything around it moves."""
    return {edge: (a * WIDTH + b * HEIGHT + c * STATUS + d * second_line + e) * SCALE for edge, (a, b, c, d, e) in box.items()}


def ink(picture, box):
    """Where in this place there is something else than the ground."""
    left, top = round(box["x"]), round(box["y"])
    part = picture.crop((left, top, round(box["x"] + box["width"]), round(box["y"] + box["height"])))
    return ImageChops.difference(part, Image.new("RGB", part.size, part.getpixel((0, 0)))).convert("L").point(lambda grey: 255 * (grey > 40)).getbbox()


def near(one, other):
    return all(abs(a - b) <= 2 for a, b in zip(one, other))


def parts_in_place(what, picture, screen, base, second_line=0):
    """Each filled part: its colour just inside its left and right edges, the ground just outside."""
    ground = rgb(LOOK[screen]["ground"][base]["background"])
    for part, look in LOOK[screen].items():
        if "box" not in look or not look[base].get("background", "rgba").startswith("rgb("):
            continue
        box, fill = place(look["box"], second_line), rgb(look[base]["background"])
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
parts_in_place("a caller without a name: the phone sign", glass("number"), "ringing_unknown", "light")
check("a caller without a name has no initials", "avatar" not in picture._labels)
check("a caller without a name: the number", picture._labels["name"].get_text() == "+358 401 234567", picture._labels["name"].get_text())

# The same callers as in the pictures of the page (apps/ui/phone-call-look.mjs).
LONG_NAMES = [({"name": "Maximiliane von Hohenstein"}, "long", False), ({"name": "Maximiliane Alexandra Philippa von Hohenstein-Example"}, "longest", True)]
LONG_NUMBER = [({"name": " ", "number": "+358401234567890123456"}, "long", False)]
for screen, callers in (("ringing", LONG_NAMES), ("answered", LONG_NAMES), ("ringing_unknown", LONG_NUMBER)):
    look = LOOK[screen]
    call = {**CALL, "answered_at_ms": round((time.time() - 72) * 1000) if screen == "answered" else None}
    for caller, picture_name, cut in callers:
        picture.show(ringing=screen != "answered", call={**call, **caller}, dark=False)
        if screen == "answered":
            turn(own.HANG_UP_AFTER_SECS)
        seen = glass(f"{screen}-light-{picture_name}")
        what = f"{screen}, {picture_name} caller"
        parts_in_place(what, seen, screen, "light", second_line=1)
        layout = picture._labels["name"].get_layout()
        check(f"{what}: two lines", layout.get_line_count() == 2, layout.get_line_count())
        check(f"{what}: cut only after the second", layout.is_ellipsized() == cut)
        letters = {part: label.get_style_context().get_property("font-size", Gtk.StateFlags.NORMAL) for part, label in picture._labels.items()}
        check(f"{what}: no letters get smaller", (letters["name"], letters["status"]) == (32, 14), letters)
        # Both lines have ink where the page has them: from a capital's top to the line's foot.
        box = place(look["name"]["box"], 1)
        height = look["name"]["lineHeight"] * SCALE
        sign = place(look["avatar" if "avatar" in look else "badge"]["box"], 1)
        check(f"{what}: the round sign ends above the letters", sign["y"] + sign["height"] <= box["line"] - height - 50, (sign, box))
        for number, foot in enumerate((box["line"] - height, box["line"]), 1):
            left, top, right, bottom = ink(seen, {"x": box["x"], "width": box["width"], "y": foot - 50, "height": 50})
            check(f"{what}: line {number}", left >= 0 and right <= box["width"] and 0 <= top <= 6 and abs(left - (box["width"] - right)) <= (40 if cut else 12), (left, top, right, bottom))
        box = place(look["status"]["box"], 1)
        _left, top, _right, bottom = ink(seen, {**box, "y": box["y"] - 8, "height": box["height"] + 16})
        check(f"{what}: the line below it", 8 <= top and bottom <= box["height"] + 8, (top, bottom, box["height"]))

picture.show(ringing=True, call={**CALL, "name": None}, dark=False)
turn(0.1)
ans_btn, dec_btn = button("Answer"), button("Decline")
picture.show(ringing=True, call=CALL, dark=False)
turn(0.1)
check("contact name resolving keeps Answer and Decline button widgets in place", button("Answer") is ans_btn and button("Decline") is dec_btn)
check("contact name resolving updates the caller header in place", picture._labels["name"].get_text() == "Anna Example", picture._labels["name"].get_text())
press("Answer")
press("Decline")
check("the first press counts, once", pressed == [("answer", "c1")], pressed)
picture.show(ringing=True, call={**CALL, "card": "The call could not be answered"}, dark=False)
turn(0.1)
check("a failure is said", picture._labels["status"].get_text() == "The call could not be answered")
press("Decline")
check("and the buttons are back", pressed[1:] == [("decline", "c1")], pressed)
kernel_listens = False
picture.show(ringing=True, call={**CALL, "name": None}, dark=False)
turn(0.1)
ans_btn, dec_btn = button("Answer"), button("Decline")
picture.show(ringing=True, call=CALL, dark=False)
turn(0.1)
check("contact name resolving keeps Answer and Decline button widgets in place", button("Answer") is ans_btn and button("Decline") is dec_btn)
check("contact name resolving updates the caller header in place", picture._labels["name"].get_text() == "Anna Example", picture._labels["name"].get_text())
press("Answer")
check("without a kernel the picture says so", picture._labels["status"].get_text() == own.NO_KERNEL)
check("and the buttons stay", button("Answer").get_sensitive())
kernel_listens = True
picture.show(ringing=True, call=CALL, dark=False)
check("the kernel is back: the card's words again", picture._labels["status"].get_text() == "Incoming call", picture._labels["status"].get_text())
press("Answer")
check("a press waits for the kernel", not button("Answer").get_sensitive() and not button("Decline").get_sensitive())
picture.show(ringing=True, call=CALL, dark=False)
check("a choice that did not go through brings the buttons back, also with the same words", button("Answer").get_sensitive() and button("Decline").get_sensitive())
pressed.clear()
running = {**CALL, "card": None, "answered_at_ms": round(time.time() * 1000)}
picture.show(ringing=False, call=running, dark=False)
hang_btn = button("")
picture.show(ringing=False, call={**running, "answered_at_ms": running["answered_at_ms"] + 50}, dark=False)
check("same-call update keeps the Hang up button widget in place", button("") is hang_btn)
press("")
check("Hang up works immediately after Answer (no blind window)", pressed == [("hang_up", "c1")], pressed)
press("")
check("Hang up counts once while in flight", pressed == [("hang_up", "c1")], pressed)
picture.show(ringing=False, call=running, dark=False)
press("")
check("a call that could not be ended has its button back at once", pressed == [("hang_up", "c1")] * 2, pressed)
# Repeated Answer -> immediate Hang up cycles must succeed every single time.
pressed.clear()
for i in range(5):
    cid = f"repeat-{i}"
    rcall = {**CALL, "id": cid, "card": "Incoming call", "answered_at_ms": None}
    acall = {**CALL, "id": cid, "card": None, "answered_at_ms": round(time.time() * 1000)}
    picture.show(ringing=True, call=rcall, dark=False)
    press("Answer")
    picture.show(ringing=False, call=acall, dark=False)
    press("")
check("five consecutive Answer -> immediate Hang up cycles all fire", pressed == [x for i in range(5) for x in (("answer", f"repeat-{i}"), ("hang_up", f"repeat-{i}"))], pressed)
picture.show(ringing=False, call=running, dark=False)
kernel_listens = False
press("")
turn(1.2)
check("without a kernel an answered call says so, and keeps saying it", picture._labels["status"].get_text() == own.NO_KERNEL, picture._labels["status"].get_text())
picture.show(ringing=False, call=running, dark=False)
check("the kernel is back: the call's time again", picture._labels["status"].get_text().startswith("0:0"), picture._labels["status"].get_text())
picture.hide()
check("nothing is left", window.get_child() is None)
print("end", flush=True)
sys.stdout.flush()
os._exit(failed)
