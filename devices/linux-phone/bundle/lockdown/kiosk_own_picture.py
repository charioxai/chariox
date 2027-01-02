# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""What the display program draws itself while the page hangs: a ringing call, an answered one, or only the clock.

Its places, sizes and colours are those of the real call screen, measured on it by apps/ui/phone-call-look.mjs (call-look.json),
so that the change to the real screen is not seen as a jump. Who is calling is only drawn, never written to a file or a log.
"""
import json
import time
from pathlib import Path

LOOK_PATH = Path(__file__).with_name("call-look.json")
FONT = '"Instrument Sans", sans-serif'
# Hang up must accept taps immediately once the answered call screen is shown (no 600 ms blind window).
HANG_UP_AFTER_SECS = 0.0
# If a hang-up press does not end the call within this time, re-enable the button so another tap works.
HANG_UP_RETRY_SECS = 1.0
NO_KERNEL = "Chariox is starting again. Try again in a moment."


def dial_number(raw, two_digit_country_codes):
    """A number as the page writes it (formatDialNumber in packages/terminal-domain)."""
    clean = "".join(ch for i, ch in enumerate(raw.strip()) if ch in "0123456789*#" or (ch == "+" and i == 0))
    if not clean or "*" in clean or "#" in clean:
        return clean
    if clean.startswith("+"):
        digits = clean[1:]
        length = 1 if digits.startswith("1") else 2 if digits[:2] in two_digit_country_codes else 3
        rest = digits[length:]
        groups = [rest[:3], rest[3:6], rest[6:]] if length == 1 and len(rest) > 7 else [rest[:3], rest[3:]]
        return " ".join(["+" + digits[:length], *filter(None, groups)])
    if len(clean) <= 4:
        return clean
    if clean.startswith("0"):
        return f"{clean[:4]} {clean[4:]}"
    return f"{clean[:3]} {clean[3:]}" if len(clean) >= 7 else clean


def initials(name):
    """The letters in the round picture, as contactInitials in packages/terminal-domain chooses them."""
    words = [next((ch.upper() for ch in word if ch.isalnum()), "") for word in (name or "").split()] or [""]
    if len(words) >= 2 and words[0] and words[-1]:
        return words[0] + words[-1]
    return words[0] or "#"


def call_time(answered_at_ms, now):
    minutes, seconds = divmod(max(0, int(now - answered_at_ms / 1000)), 60)
    hours, minutes = divmod(minutes, 60)
    return f"{hours}:{minutes:02}:{seconds:02}" if hours else f"{minutes}:{seconds:02}"


class OwnPicture:
    """Covers `window` with the picture. `press(action, call_id)` returns whether the kernel could be told."""

    def __init__(self, window, press, *, status_height=0, page_scale=1.0):
        from gi.repository import GLib, Gtk, Pango

        self._GLib, self._Gtk, self._Pango = GLib, Gtk, Pango
        self._window, self._press = window, press
        self._status_height, self._scale = status_height, page_scale
        self._look = json.loads(LOOK_PATH.read_text(encoding="utf-8"))
        self._box = None
        self._header = None
        self._shown = None
        self._layout = None
        self._labels = {}
        self._buttons = {}
        # A press waits for the kernel's next word.
        self._pressed_last = False
        self._tick = None
        self._retry_timer = None
        # A window that is shown for the first time gets its size from the compositor only after the picture is asked for.
        window.connect("size-allocate", self._window_has_size)

    @property
    def rings(self):
        return bool(self._shown) and self._shown[0] == "ringing"

    @property
    def shows_call(self):
        return bool(self._shown) and self._shown[0] in ("ringing", "answered")

    def show(self, *, ringing, call, dark):
        """`call` is the kernel's word on the call (docs/DEVICE_SERVICE_V1.md, section 7), or None before it came."""
        # Nobody may see a ringing call that they can neither take nor refuse: until the kernel has said that a card waits for
        # the person, the clock stands. Once shown, the call stays while the kernel does what was chosen.
        if ringing and call and (call["card"] or (self.rings and self._shown[1]["id"] == call["id"])):
            screen = "ringing"
        elif not ringing and call and call["answered_at_ms"]:
            screen = "answered"
        else:
            screen, call = "locked", None
        size = self._window.get_allocated_width(), self._window.get_allocated_height()
        layout = (
            screen,
            call["id"] if call else None,
            dark,
            size,
        )
        if self._box is None or layout != self._layout:
            self._shown = (screen, call, dark, size)
            self._layout = layout
            self._draw(screen, call, "dark" if dark else "light", size)
        elif (screen, call, dark, size) != self._shown or self._pressed_last:
            # Same screen, call, theme, and size (including async contact name/number resolution):
            # keep live Gtk.Button widgets untouched so an in-flight tap is never lost, and update
            # only the caller header and button sensitivity in place.
            prev_call = self._shown[1]
            self._shown = (screen, call, dark, size)
            self._cancel_retry_timer()
            if (call and (call["name"] or "").strip()) != (prev_call and (prev_call["name"] or "").strip()) or (
                call and call["number"]
            ) != (prev_call and prev_call["number"]):
                self._fill_header(screen, call, "dark" if dark else "light", size)
            for action, button in self._buttons.items():
                button.set_sensitive(self._ready(action, call))
            if call and "status" in self._labels:
                self._labels["status"].set_text(self._status(call))
        self._pressed_last = False
        if self._tick is None:
            self._tick = self._GLib.timeout_add(1000, self._write_time)

    def _window_has_size(self, _window, place):
        if self._shown and self._shown[3] != (place.width, place.height):
            self._GLib.idle_add(self._fit)

    def _fit(self):
        size = self._window.get_allocated_width(), self._window.get_allocated_height()
        if self._shown and self._shown[3] != size:
            screen, call, dark, _size = self._shown
            self._shown = (screen, call, dark, size)
            self._layout = (
                screen,
                call["id"] if call else None,
                dark,
                size,
            )
            self._draw(screen, call, "dark" if dark else "light", size)
        return False

    def _cancel_retry_timer(self):
        if self._retry_timer is not None:
            self._GLib.source_remove(self._retry_timer)
            self._retry_timer = None

    def hide(self):
        self._cancel_retry_timer()
        if self._tick is not None:
            self._GLib.source_remove(self._tick)
            self._tick = None
        if self._box is not None:
            self._window.remove(self._box)
            self._box.destroy()
            self._box = None
        self._header = None
        self._shown = None
        self._layout = None
        self._labels = {}
        self._buttons = {}
        self._pressed_last = False

    @staticmethod
    def _status(call):
        return call_time(call["answered_at_ms"], time.time()) if call["answered_at_ms"] else call["card"] or "Incoming call"

    @staticmethod
    def _ready(action, call):
        return action == "hang_up" or call["card"] is not None

    def _draw(self, screen, call, base, size):
        Gtk = self._Gtk
        self._cancel_retry_timer()
        before, self._box = self._box, Gtk.Fixed()
        self._header = Gtk.Fixed()
        self._labels = {}
        self._buttons = {}
        name = call and (call["name"] or "").strip()
        parts = self._look["ringing_unknown" if screen == "ringing" and not name else screen]
        for surface, height in (("ground", size[1]), ("bar", round(self._status_height * self._scale))):
            paper = Gtk.Box()
            paper.set_size_request(max(0, size[0]), max(0, height))
            self._style(paper, f"* {{ background: {parts[surface][base]['background']}; }}")
            self._box.put(paper, 0, 0)
        self._box.put(self._header, 0, 0)
        self._fill_header(screen, call, base, size)
        buttons = {"answer": "Answer", "decline": "Decline", "hang_up": ""}
        for part, look in parts.items():
            if "box" not in look or part not in buttons:
                continue
            place = self._place(look["box"], size)
            self._buttons[part] = self._button(part, buttons[part], call, look, base, place)
            self._box.put(self._buttons[part], place["x"], place["y"])
        if "hang_up_icon" in parts and "box" in parts["hang_up_icon"]:
            place = self._place(parts["hang_up_icon"]["box"], size)
            self._box.put(self._icon("hang_up_icon", base, place), place["x"], place["y"])
        if before is not None:
            self._window.remove(before)
            before.destroy()
        self._window.add(self._box)
        self._box.show_all()

    def _fill_header(self, screen, call, base, size):
        """Render or refresh non-button header elements (avatar/badge, name, number, status, clock) without disturbing live buttons."""
        for child in list(self._header.get_children()):
            self._header.remove(child)
            child.destroy()
        self._labels = {}
        name = call and (call["name"] or "").strip()
        parts = self._look["ringing_unknown" if screen == "ringing" and not name else screen]
        number = call and call["number"] and dial_number(call["number"], self._look["twoDigitCountryCodes"])
        texts = {
            "time": time.strftime("%H:%M"),
            "clock": time.strftime("%H:%M"),
            "name": name or number or "Unknown caller",
            "number": number if name and number else "",
            "status": call and self._status(call),
            "avatar": initials(name),
        }
        two_lines = "name" in parts and self._two_lines(texts["name"], parts["name"], size)
        fixed_parts = {"answer", "decline", "hang_up", "hang_up_icon"}
        for part, look in parts.items():
            if "box" not in look or part in fixed_parts or (part == "time" and not self._status_height):
                continue
            place = self._place(look["box"], size, two_lines)
            if "svg" in look:
                self._header.put(self._icon(part, base, place), place["x"], place["y"])
            else:
                self._header.put(self._panel(look, base, place), place["x"], place["y"])
                if part in texts:
                    self._labels[part] = self._put_text(texts[part], look, base, place, container=self._header)
        self._write_time()
        self._header.show_all()

    def _two_lines(self, name, look, size):
        """As on the page, a name that does not fit takes a second line, and what does not fit there ends in "…"."""
        place = self._place(look["box"], size)
        return self._label(name, look, place["letters"]).get_layout().get_pixel_size()[0] > place["width"]

    def _place(self, box, size, two_lines=False):
        width, height = (edge / self._scale for edge in size)
        place = {
            edge: (by_width * width + by_height * height + by_status * self._status_height + by_second_line * two_lines + rest) * self._scale
            for edge, (by_width, by_height, by_status, by_second_line, rest) in box.items()
        }
        return {edge: value if edge == "letters" else round(value) for edge, value in place.items()}

    def _style(self, widget, css):
        provider = self._Gtk.CssProvider()
        provider.load_from_data(css.encode())
        widget.get_style_context().add_provider(provider, self._Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 2)

    def _font(self, look, letters):
        # The page's letters have one weight: a browser makes them bold from 600 on, GTK only from 700 on.
        return f"{700 if look['weight'] >= 600 else 400} {letters}px {FONT}"

    def _box_css(self, look, base):
        colours = look[base]
        return (
            f"* {{ min-width: 0; min-height: 0; margin: 0; padding: 0; box-shadow: none; text-shadow: none; outline: none;"
            f" background: {colours['background']}; border: 1px solid {colours['border']}; border-radius: {round(look['radius'] * self._scale)}px; }}"
        )

    def _panel(self, look, base, place):
        panel = self._Gtk.Box()
        panel.set_size_request(max(0, place["width"]), max(0, place["height"]))
        self._style(panel, self._box_css(look, base))
        return panel

    def _label(self, text, look, letters):
        label = self._Gtk.Label(label=text)
        self._style(label, f"* {{ font: {self._font(look, letters)}; }}")
        if look.get("tabular"):
            self._style(label, '* { font-feature-settings: "tnum"; }')
        # A browser sets letters between the dots too, GTK's own style only on them: a name would break into lines elsewhere.
        attributes = self._Pango.AttrList()
        attributes.insert(self._Pango.attr_letter_spacing_new(round(look.get("spacing", 0) * letters * self._Pango.SCALE)))
        label.set_attributes(attributes)
        label.get_pango_context().set_round_glyph_positions(False)
        return label

    def _put_text(self, text, look, base, place, container=None):
        """On the line where the page has it, in the middle of its place."""
        label = self._label(text, look, place["letters"])
        self._style(label, f"* {{ color: {look[base]['text']}; }}")
        wide = label.get_layout().get_pixel_size()[0]
        line = place["line"]
        if "lineHeight" in look and wide > place["width"]:
            # `line` is the last one's.
            line -= round(look["lineHeight"] * self._scale)
            attributes = label.get_attributes()
            attributes.insert(self._Pango.attr_line_height_new_absolute(round(look["lineHeight"] * self._scale * self._Pango.SCALE)))
            label.set_attributes(attributes)
            label.set_line_wrap(True)
            label.set_line_wrap_mode(self._Pango.WrapMode.WORD_CHAR)
            label.set_lines(2)
            label.set_ellipsize(self._Pango.EllipsizeMode.END)
            label.set_justify(self._Gtk.Justification.CENTER)
            label.set_max_width_chars(1)
            wide = 0
        label.set_size_request(max(0, place["width"]), -1)
        above = label.get_layout().get_baseline() // self._Pango.SCALE
        (container or self._box).put(label, place["x"] - max(0, wide - place["width"]) // 2, line - above)
        return label

    def _icon(self, part, base, place):
        icon = self._Gtk.Box()
        icon.set_size_request(max(0, place["width"]), max(0, place["height"]))
        picture = LOOK_PATH.with_name(f"call-{part.replace('_', '-')}-{base}.png")
        self._style(icon, f'* {{ background: url("{picture.as_uri()}") center / contain no-repeat; }}')
        return icon

    def _button(self, action, text, call, look, base, place):
        button = self._Gtk.Button(label=text)
        self._style(button, self._box_css(look, base))
        self._style(button, "*:disabled { opacity: 0.5; }")
        if text:
            self._style(button.get_child(), f"* {{ color: {look[base]['text']}; font: {self._font(look, place['letters'])}; }}")
        button.set_size_request(max(0, place["width"]), max(0, place["height"]))
        button.set_can_focus(False)
        button.get_accessible().set_name(text or "Hang up")
        button.set_sensitive(self._ready(action, call))
        button.connect("clicked", self._pressed, action, call["id"])
        return button

    def _re_enable_hang_up(self, call_id):
        self._retry_timer = None
        if self._shown and self._shown[0] == "answered" and self._shown[1] and self._shown[1]["id"] == call_id:
            btn = self._buttons.get("hang_up")
            if btn is not None:
                btn.set_sensitive(True)
        return False

    def _pressed(self, _button, action, call_id):
        self._pressed_last = True
        if self._press(action, call_id):
            for button in self._buttons.values():
                button.set_sensitive(False)
            if action == "hang_up":
                self._cancel_retry_timer()
                self._retry_timer = self._GLib.timeout_add(
                    int(HANG_UP_RETRY_SECS * 1000), self._re_enable_hang_up, call_id
                )
        else:
            self._labels["status"].set_text(NO_KERNEL)

    def _write_time(self):
        for part in {"time", "clock"} & self._labels.keys():
            self._labels[part].set_text(time.strftime("%H:%M"))
        screen, call, _dark, _size = self._shown
        if screen == "answered" and self._labels["status"].get_text() != NO_KERNEL:
            self._labels["status"].set_text(self._status(call))
        return True
