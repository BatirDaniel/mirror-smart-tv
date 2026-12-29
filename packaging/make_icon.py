"""Draws the TV Cast app icon (1024x1024 PNG) with only the standard library."""
import math, struct, sys, zlib

N = 1024
def clamp(x): return max(0, min(255, int(x)))

def rr_dist(x, y, cx, cy, hw, hh, r):
    # signed distance to a rounded rectangle
    qx, qy = abs(x - cx) - hw + r, abs(y - cy) - hh + r
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r

def cov(d): return max(0.0, min(1.0, 0.5 - d))  # 1px antialiasing

rows = []
for y in range(N):
    row = bytearray([0])
    for x in range(N):
        # macOS squircle-ish background
        a = cov(rr_dist(x, y, 512, 512, 412, 412, 92))
        t = (x + y) / (2 * N)
        r, g, b = 40 + 60 * t, 70 + 30 * t, 230 - 60 * t           # blue → violet
        # TV body
        tv = cov(rr_dist(x, y, 512, 470, 280, 190, 36))
        scr = cov(rr_dist(x, y, 512, 470, 248, 158, 18))
        r, g, b = r + (245 - r) * tv, g + (247 - g) * tv, b + (255 - b) * tv
        r, g, b = r + (22 - r) * scr, g + (26 - g) * scr, b + (48 - b) * scr
        # stand
        st = cov(rr_dist(x, y, 512, 700, 120, 14, 14)) + cov(rr_dist(x, y, 512, 672, 22, 26, 4))
        st = min(1, st)
        r, g, b = r + (245 - r) * st, g + (247 - g) * st, b + (255 - b) * st
        # cast waves (bottom-left corner of the screen)
        ox, oy = 300, 600
        dd = math.hypot(x - ox, y - oy)
        wave = 0.0
        if x > ox and y < oy and scr > 0:
            for rad in (60, 120, 180):
                wave = max(wave, cov(abs(dd - rad) - 13))
            wave = max(wave, cov(dd - 24))
        r, g, b = r + (90 - r) * wave, g + (200 - g) * wave, b + (255 - b) * wave
        row += bytes([clamp(r), clamp(g), clamp(b), clamp(255 * a)])
    rows.append(bytes(row))

def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", N, N, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(b"".join(rows), 9)) + chunk(b"IEND", b"")
open(sys.argv[1], "wb").write(png)
