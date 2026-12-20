#!/usr/bin/env python3
"""MP-08/MP-09/MP-10/MP-11: compare source and mirrored page screenshots by pixels.

Capture the source through KernelBrowser screenshot and the selected viewer's
page iframe at the same settled scene. --roi is a fractional page rectangle;
use it to exclude DOM controls drawn above the canvas, never a failing canvas.
For full viewport comparisons --ad-slots takes a JSON file like
{"dpr":2,"source":{"a":[20,20,100,80]},"viewer":{"a":[20,20,100,80]}}.
Use stable slot IDs and visible [left,top,width,height] in physical pixels.
Only the shared interior is ignored. The diff image always retains all pixels.
"""
import argparse
import json
from pathlib import Path

from PIL import Image, ImageChops


def slot_mask(size, slots):
    if (not isinstance(slots, dict) or set(slots) != {"dpr", "source", "viewer"}
            or type(slots["dpr"]) is not int or slots["dpr"] not in (1, 2)):
        raise ValueError("ad slots require dpr (1 or 2), source and viewer")
    dpr = slots["dpr"]

    def rectangles(boxes):
        if not isinstance(boxes, dict):
            raise ValueError("expected slot ID to rectangle mapping")
        result = {}
        for name, rect in boxes.items():
            if not name or not isinstance(rect, list) or len(rect) != 4 or any(type(n) is not int for n in rect):
                raise ValueError("expected named rectangle of four integers")
            x, y, w, h = rect
            if not (0 <= x < x + w <= size[0] and 0 <= y < y + h <= size[1]):
                raise ValueError("slot rectangle must be nonempty and inside the image")
            if any(x < right and y < bottom and x + w > left and y + h > top
                   for left, top, right, bottom, _, _ in result.values()):
                raise ValueError("overlapping slots could hide another slot's boundary")
            result[name] = (x, y, x + w, y + h, w, h)
        return result

    source, viewer = rectangles(slots["source"]), rectangles(slots["viewer"])
    mask = Image.new("L", size, 255)
    delta = 0
    inset = 2 * dpr
    for name in source.keys() & viewer.keys():
        a, b = source[name], viewer[name]
        delta = max(delta, max(abs(i - j) for i, j in zip(a, b)))
        left, top = max(a[0], b[0]) + inset, max(a[1], b[1]) + inset
        right, bottom = min(a[2], b[2]) - inset, min(a[3], b[3]) - inset
        if left < right and top < bottom:
            mask.paste(0, (left, top, right, bottom))
    return mask, {"max_slot_delta_css_px": delta / dpr,
                  "unmatched_slots": len(source.keys() ^ viewer.keys())}


def compare(source, viewer, roi, slots=None, channel_tolerance=16):
    source = source.convert("RGB")
    viewer = viewer.convert("RGB")
    if viewer.size != source.size:
        raise ValueError("image sizes differ, capture matching physical viewports")
    x, y, width, height = roi
    if not (0 <= x < 1 and 0 <= y < 1 and width > 0 and height > 0
            and x + width <= 1 and y + height <= 1):
        raise ValueError("ROI must be a nonempty fractional page rectangle")
    w, h = source.size
    box = (round(x * w), round(y * h), round((x + width) * w), round((y + height) * h))
    difference = ImageChops.difference(source.crop(box), viewer.crop(box))
    if not all(difference.size):
        raise ValueError("ROI contains no pixels")
    if slots is not None and box != (0, 0, w, h):
        raise ValueError("ad slots require the whole viewport")
    mask, geometry = slot_mask(source.size, slots) if slots is not None else (None, {})
    red, green, blue = difference.split()
    peak = ImageChops.lighter(red, ImageChops.lighter(green, blue))
    raw = peak.histogram()
    histogram = peak.histogram(mask) if mask is not None else raw
    count = sum(histogram)
    if not count:
        raise ValueError("ad mask leaves no scored pixels")
    channels = difference.histogram(mask)
    return {**geometry, "pixels": count, "masked_pixels": sum(raw) - count,
            "mismatch_fraction": sum(histogram[channel_tolerance + 1:]) / count,
            "raw_mismatch_fraction": sum(raw[channel_tolerance + 1:]) / sum(raw),
            "mean_channel_error": sum((i % 256) * n for i, n in enumerate(channels)) / (3 * count),
            "channel_tolerance": channel_tolerance, "source_size": source.size,
            "roi": roi}, difference


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("viewer", type=Path)
    parser.add_argument("--roi", nargs=4, type=float, default=[0, 0, 1, 1])
    parser.add_argument("--max-mismatch", type=float, default=0.03)
    parser.add_argument("--diff", type=Path, required=True)
    parser.add_argument("--ad-slots", type=Path)
    args = parser.parse_args()
    try:
        slots = json.loads(args.ad_slots.read_text()) if args.ad_slots else None
        if args.ad_slots and slots is None:
            raise ValueError("expected ad slot mapping")
        with Image.open(args.source) as source, Image.open(args.viewer) as viewer:
            result, difference = compare(source, viewer, args.roi, slots)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    difference.save(args.diff)
    result.update(max_mismatch=args.max_mismatch,
                  passed=(result["mismatch_fraction"] <= args.max_mismatch
                          and not result.get("unmatched_slots")
                          and result.get("max_slot_delta_css_px", 0) <= 2))
    print(json.dumps(result))
    raise SystemExit(0 if result["passed"] else 1)


if __name__ == "__main__":
    main()
