#!/usr/bin/env python3
"""Draw the app icon and the disk image background. Standard library only.

Run it after changing anything here and commit what it writes:

    python3 packaging/dmg/make-art.py

writes packaging/omsubsys.icns, and background.png and background@2x.png
beside this file. iconutil makes the .icns, so it needs a Mac.
"""
import pathlib
import struct
import subprocess
import tempfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent

PANEL = (0x1D, 0x1F, 0x29)  # the client's panel and border colours
BORDER = (0x3A, 0x3F, 0x5B)
GREEN = (0x9E, 0xCE, 0x6A)  # packaging/omarchy-icon.png
# Finder draws icon labels black in light mode and white in dark mode. This
# slate has about the same contrast (4.5:1) against both.
SLATE = (0x6D, 0x75, 0x93)

# packaging/omarchy-icon.png, one character for each 20 px cell.
MARK = """
###############
#......#......#
#.######...##.#
#.#.........#.#
#.#.........#.#
#.#.........#.#
#.#.........#.#
###.........#.#
#.#.........#.#
#.#.........#.#
#.#.........#.#
#.#.........#.#
#.###########.#
#......#......#
########.######
""".split()


class Canvas:
    """RGBA pixels, drawn in points at `scale` pixels per point."""

    def __init__(self, width, height, scale=1.0):
        self.scale = scale
        self.width = round(width * scale)
        self.height = round(height * scale)
        self.pixels = [[(0, 0, 0, 0)] * self.width for _ in range(self.height)]

    def blend(self, x, y, color, coverage):
        r, g, b, a = self.pixels[y][x]
        alpha = coverage + a / 255 * (1 - coverage)
        if alpha <= 0:
            return
        under = a / 255 * (1 - coverage)
        self.pixels[y][x] = tuple(
            round((new * coverage + old * under) / alpha) for new, old in zip(color, (r, g, b))
        ) + (round(alpha * 255),)

    def rect(self, x, y, width, height, color, radius=0.0):
        """A rectangle with anti-aliased edges and, optionally, round corners."""
        s = self.scale
        left, top, right, bottom = x * s, y * s, (x + width) * s, (y + height) * s
        radius *= s
        for py in range(max(0, int(top)), min(self.height, int(bottom) + 1)):
            tall = min(bottom, py + 1) - max(top, py)
            for px in range(max(0, int(left)), min(self.width, int(right) + 1)):
                wide = min(right, px + 1) - max(left, px)
                coverage = max(0.0, wide) * max(0.0, tall)
                dx = max(left + radius - (px + 0.5), (px + 0.5) - (right - radius))
                dy = max(top + radius - (py + 0.5), (py + 0.5) - (bottom - radius))
                if radius and dx > 0 and dy > 0:
                    coverage = max(0.0, min(1.0, radius - (dx * dx + dy * dy) ** 0.5 + 0.5))
                if coverage:
                    self.blend(px, py, color, coverage)

    def png(self, path, dpi):
        def chunk(kind, data):
            body = kind + data
            return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

        rows = b"".join(b"\0" + bytes(c for pixel in row for c in pixel) for row in self.pixels)
        per_metre = round(dpi / 0.0254)
        path.write_bytes(
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 6, 0, 0, 0))
            + chunk(b"pHYs", struct.pack(">IIB", per_metre, per_metre, 1))
            + chunk(b"IDAT", zlib.compress(rows, 9))
            + chunk(b"IEND", b"")
        )


def app_icon(pixels):
    """The mark on a dark tile, on Apple's 1024-point icon grid."""
    canvas = Canvas(1024, 1024, pixels / 1024)
    canvas.rect(100, 100, 824, 824, BORDER, radius=186)
    canvas.rect(112, 112, 800, 800, PANEL, radius=174)
    cell = 36
    start = (1024 - cell * len(MARK)) / 2
    for row, line in enumerate(MARK):
        for column, mark in enumerate(line):
            if mark == "#":
                canvas.rect(start + column * cell, start + row * cell, cell, cell, GREEN)
    return canvas


def background(scale):
    """640x440 points: a slate card for the two icons and an arrow between.

    The icon centres are in settings.py. The window shows the top 400 or so
    points; the rest only covers differences in title bar height.
    """
    canvas = Canvas(640, 440, scale)
    canvas.rect(0, 0, 640, 440, PANEL)
    canvas.rect(32, 48, 576, 304, SLATE, radius=18)
    # A pixel arrow in the mark's square blocks, centred between the icons at
    # (170, 188) and (470, 188): (left, top, width, height) in 8-point cells.
    cell = 8
    shaft = [(0, 4, 6, 2)]
    head = [(6 + step, step, 1, 10 - 2 * step) for step in range(5)]
    for left, top, width, height in shaft + head:
        canvas.rect(276 + left * cell, 148 + top * cell, width * cell, height * cell, PANEL)
    return canvas


def main():
    background(1).png(HERE / "background.png", 72)
    background(2).png(HERE / "background@2x.png", 144)
    with tempfile.TemporaryDirectory() as scratch:
        iconset = pathlib.Path(scratch) / "omsubsys.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            app_icon(size).png(iconset / f"icon_{size}x{size}.png", 72)
            app_icon(size * 2).png(iconset / f"icon_{size}x{size}@2x.png", 144)
        subprocess.run(
            ["/usr/bin/iconutil", "-c", "icns", "-o", HERE.parent / "omsubsys.icns", iconset],
            check=True,
        )


if __name__ == "__main__":
    main()
