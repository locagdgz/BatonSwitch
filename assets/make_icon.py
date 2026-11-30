"""Render BatonSwitch's icons with no dependencies.

The mark: a monitor with three input lights beneath it, one lit. It is the
product in one picture: one screen, three computers, one of them showing.

    python3 assets/make_icon.py            # writes assets/icon-1024.png + tray icons

Shapes are signed distance fields with analytic anti-aliasing (coverage =
0.5 - distance), so one sample per pixel is enough.
"""
import math
import os
import struct
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)


def write_png(path, w, h, rgba):
    raw = b"".join(b"\x00" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(data)


def rrect(px, py, cx, cy, hw, hh, r):
    qx = abs(px - cx) - (hw - r)
    qy = abs(py - cy) - (hh - r)
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r


def circle(px, py, cx, cy, r):
    return math.hypot(px - cx, py - cy) - r


def cov(d):
    return min(1.0, max(0.0, 0.5 - d))


def over(dst, src, a):
    """Composite src (r,g,b) with coverage a over dst (r,g,b,alpha) in 0..1."""
    r, g, b, da = dst
    oa = a + da * (1 - a)
    if oa == 0:
        return (0, 0, 0, 0)
    mix = lambda s, d: (s * a + d * da * (1 - a)) / oa
    return (mix(src[0], r), mix(src[1], g), mix(src[2], b), oa)


def hexrgb(h):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) / 255 for i in (0, 2, 4))


TOP, BOTTOM = hexrgb("#2C2E36"), hexrgb("#141519")
INK = hexrgb("#F2F3F5")
LIT = hexrgb("#4ADE80")
DIM = hexrgb("#4A4D57")


def app_icon(size):
    s = size / 1024
    inset, radius = 72 * s, 208 * s
    half = size / 2 - inset
    # Monitor: a rounded outline, sitting a little above center.
    mcx, mcy, mhw, mhh, mr, stroke = 512 * s, 452 * s, 268 * s, 178 * s, 46 * s, 46 * s
    # Input lights.
    ly, lr, gap = 742 * s, 30 * s, 112 * s
    lights = [(512 * s - gap, DIM), (512 * s, LIT), (512 * s + gap, DIM)]

    out = bytearray(size * size * 4)
    for y in range(size):
        py = y + 0.5
        t = y / size
        bg = tuple(TOP[k] * (1 - t) + BOTTOM[k] * t for k in range(3))
        for x in range(size):
            px = x + 0.5
            a = cov(rrect(px, py, size / 2, size / 2, half, half, radius))
            if a <= 0:
                continue
            c = (bg[0], bg[1], bg[2], a)
            ring = abs(rrect(px, py, mcx, mcy, mhw, mhh, mr)) - stroke / 2
            c = over(c, INK, cov(ring) * a)
            for lx, col in lights:
                c = over(c, col, cov(circle(px, py, lx, ly, lr)) * a)
            i = (y * size + x) * 4
            out[i:i + 4] = bytes(round(v * 255) for v in c)
    return out


def tray_icon(size):
    """Monochrome (template) version: white on transparent; the lit input is
    a filled dot, the others rings, so it still reads without color."""
    s = size / 24
    out = bytearray(size * size * 4)
    for y in range(size):
        py = (y + 0.5) / s
        for x in range(size):
            px = (x + 0.5) / s
            ring = abs(rrect(px, py, 12, 9.5, 9.25, 6.25, 1.8)) - 0.95
            d = ring
            for cx in (7.5, 16.5):
                d = min(d, abs(circle(px, py, cx, 19.5, 1.55)) - 0.55)
            d = min(d, circle(px, py, 12, 19.5, 2.0))
            a = cov(d * s)
            i = (y * size + x) * 4
            out[i:i + 4] = bytes((255, 255, 255, round(a * 255)))
    return out


if __name__ == "__main__":
    size = int(sys.argv[1]) if len(sys.argv) > 1 else 1024
    write_png(os.path.join(HERE, "icon-1024.png"), size, size, app_icon(size))
    tray = tray_icon(44)
    write_png(os.path.join(ROOT, "src-tauri", "icons", "tray.png"), 44, 44, tray)
    # Raw RGBA for the app to load without a PNG decoder.
    with open(os.path.join(ROOT, "src-tauri", "icons", "tray.rgba"), "wb") as f:
        f.write(bytes(tray))
    print("wrote assets/icon-1024.png and src-tauri/icons/tray.{png,rgba}")
