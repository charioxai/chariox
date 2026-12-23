"""MP-11: fail closed before encoding and publishing lossy mask pixels.
Only trusted kernel masks enter here. No capture or client authority.
"""
import math
import av


def _region_values(region):
    if not isinstance(region, dict):
        raise ValueError('mask geometry unavailable')
    try:
        values = [region[k] for k in ('x', 'y', 'width', 'height')]
    except KeyError as error:
        raise ValueError('mask geometry unavailable') from error
    if any(type(v) not in (int, float) or not math.isfinite(v) for v in values):
        raise ValueError('mask geometry unavailable')
    x, y, w, h = values
    if w < 0 or h < 0:
        raise ValueError('mask geometry unavailable')
    return x, y, w, h


def bounds(regions, width, height):
    if type(width) is not int or type(height) is not int or width <= 0 or height <= 0:
        raise ValueError('mask geometry unavailable')
    if not isinstance(regions, list) or len(regions) > 50000:
        raise ValueError('mask metadata unavailable')
    result = []
    for region in regions:
        x, y, w, h = _region_values(region)
        left, top = min(width, max(0, math.floor(x))), min(height, max(0, math.floor(y)))
        right, bottom = min(width, max(0, math.ceil(x + w))), min(height, max(0, math.ceil(y + h)))
        if left < right and top < bottom:
            result.append((left, top, right, bottom))
    return result


def black_input(pixels, width, height, regions):
    if type(width) is not int or type(height) is not int or width <= 0 or height <= 0 or len(pixels) != width * height * 4:
        raise ValueError('mask raster unavailable')
    for left, top, right, bottom in bounds(regions, width, height):
        for y in range(top, bottom):
            for channel in range(3):
                if any(pixels[(y * width + left) * 4 + channel:(y * width + right) * 4:4]):
                    raise ValueError('unmasked codec input')


def mask_private(pixels, width, height, regions):
    """MP-08/MP-10/MP-11: only an encoder-private COW raster is writable.
    Same outward four-pixel padding as the host's exact/crop mask path.
    Validate all metadata before touching bytes; the capture lease is immutable.
    """
    if type(width) is not int or type(height) is not int or width <= 0 or height <= 0 or len(pixels) != width * height * 4:
        raise ValueError('mask raster unavailable')
    bounds(regions, width, height)
    padded = [dict(x=math.floor(r['x'])-4, y=math.floor(r['y'])-4,
                   width=math.ceil(r['x']+r['width'])-math.floor(r['x'])+8,
                   height=math.ceil(r['y']+r['height'])-math.floor(r['y'])+8) for r in regions]
    for left, top, right, bottom in bounds(padded, width, height):
        row = b'\x00\x00\x00\xff' * (right-left)
        for y in range(top, bottom):
            pixels[(y*width+left)*4:(y*width+right)*4] = row


class DecodedMaskGuard:
    def __init__(self, codec):
        if not isinstance(codec, str):
            raise ValueError('unsupported mask guard codec')
        if codec.startswith('avc1'):
            name = 'h264'
        elif codec == 'vp8':
            name = 'vp8'
        elif codec == 'vp9' or codec.startswith('vp09'):
            name = 'vp9'
        else:
            raise ValueError('unsupported mask guard codec')
        self.decoder = av.CodecContext.create(name, 'r')
        self.decoder.thread_count = 1

    def safe(self, packet, regions, width, height, *, y=0, source_width=None, source_height=None):
        if type(width) is not int or type(height) is not int or width <= 0 or height <= 0:
            raise ValueError('mask geometry unavailable')
        if type(y) not in (int, float) or not math.isfinite(y):
            raise ValueError('mask geometry unavailable')
        if source_width is not None and (type(source_width) not in (int, float) or not math.isfinite(source_width) or source_width <= 0):
            raise ValueError('mask geometry unavailable')
        if source_height is not None and (type(source_height) not in (int, float) or not math.isfinite(source_height) or source_height <= 0):
            raise ValueError('mask geometry unavailable')
        if not isinstance(regions, list) or len(regions) > 50000:
            raise ValueError('mask metadata unavailable')
        sx = width / (width if source_width is None else source_width)
        sy = height / (height if source_height is None else source_height)
        mapped = []
        for r in regions:
            rx, ry, rw, rh = _region_values(r)
            mapped.append(dict(x=rx * sx, y=(ry - y) * sy,
                               width=rw * sx, height=rh * sy))
        frames = self.decoder.decode(av.Packet(packet))
        if len(frames) != 1 or frames[0].width != width or frames[0].height != height:
            raise ValueError('mask decode unavailable')
        frame = frames[0].reformat(format='rgb24')
        pixels = bytes(frame.planes[0]); stride = frame.planes[0].line_size
        for left, top, right, bottom in bounds(mapped, width, height):
            for row in range(top, bottom):
                # Keep headroom below the unchanged client RGB64 gate for
                # decoder/color-conversion variation. Exact inputs are black0.
                if max(pixels[row * stride + left * 3:row * stride + right * 3], default=0) > 32:
                    return False
        return True
