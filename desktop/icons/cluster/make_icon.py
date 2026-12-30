#!/usr/bin/env python3
"""Consilium's icon and logo, fifth drawing: the cluster.

What it is: the folded mass of red neural tissue that forms at the centre of
an empty chat, cut from the field itself (`source.png`, one frame of
`cargo run --release -p consilium-field --example still -- 1120 out.ppm 500 1.5`,
cropped 736 square about the centre), on a black tile with a thin crimson rim.

The same drawing is the mark at the head of a conversation or an agent's
feed in the app (`mark.png`, the mid drawing with no tile, at twice its
40 px display size).

Each size has its own drawing:
- full (96 px and up): the tissue as rendered, cells and fibres, with the
  web outside the mass fading toward the tile's edge.
- mid (32 to 64; the desktop is 48, the panel about 32): the same, with the
  outer web cut back further and the tissue lifted, so it reads as one lit
  mass with darker folds and bright cell bodies, not as noise.
- small (16 to 24): the mass's own outline, filled flat (crimson, a brighter
  core), its two notches kept so it reads as two lobes and never as a round
  red dot; no glow or texture.

Every size is drawn at 4x and reduced in linear light; the tile's edge sits
on whole pixels. Needs numpy and Pillow.
Usage: make_icon.py   writes png/consilium-<size>.png, consilium.ico and mark.png (the
in-app mark, `desktop/app/src/widgets/beacon.rs`), and prints where the
mark's brightest cells are for the pulse the app runs over them.
"""
import io
import os
import struct

import numpy as np
from PIL import Image, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
SIZES = [16, 22, 24, 32, 48, 64, 96, 128, 256, 512]
SS = 4


def srgb2lin(c):
    return np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)


def lin2srgb(x):
    x = np.clip(x, 0, 1)
    return np.where(x <= 0.0031308, 12.92 * x, 1.055 * np.power(x, 1 / 2.4) - 0.055)


def hexlin(h):
    return srgb2lin(np.array([int(h[i:i + 2], 16) / 255 for i in (1, 3, 5)]))


TILE = hexlin("#060203")
RIM = hexlin("#7a1e34")
CRIMSON = hexlin("#d81e44")
SCARLET = hexlin("#ff2c48")
CORE = hexlin("#ffd2da")


def level_of(px):
    return "small" if px <= 24 else "mid" if px <= 64 else "full"


def source():
    a = np.asarray(Image.open(os.path.join(HERE, "source.png")).convert("RGB")).astype(float) / 255
    return srgb2lin(a)


def resample(img, S):
    """An HxWx3 linear image to S x S (Lanczos on each channel in float)."""
    return np.dstack([
        np.asarray(Image.fromarray(img[..., c].astype(np.float32)).resize((S, S), Image.LANCZOS))
        for c in range(3)
    ]).clip(0, None)


def tile_mask(S, px):
    """Coverage of the rounded tile at render size S for output px, edge on whole pixels."""
    m = max(1, round(16 / 512 * px)) * SS
    w = S - 2 * m
    r = 0.225 * w
    yy, xx = np.mgrid[0:S, 0:S] + 0.5
    qx = np.abs(xx - S / 2) - (w / 2 - r)
    qy = np.abs(yy - S / 2) - (w / 2 - r)
    d = np.hypot(np.maximum(qx, 0), np.maximum(qy, 0)) + np.minimum(np.maximum(qx, qy), 0) - r
    return np.clip(0.5 - d, 0, 1), d, w


def largest_with_holes_filled(b):
    """The largest 4-connected region of a boolean grid, with its holes filled."""
    h, w = b.shape

    def regions(grid):
        seen = np.zeros_like(grid, bool)
        for y0 in range(h):
            for x0 in range(w):
                if grid[y0, x0] and not seen[y0, x0]:
                    stack, cells = [(y0, x0)], []
                    seen[y0, x0] = True
                    while stack:
                        y, x = stack.pop()
                        cells.append((y, x))
                        for y2, x2 in ((y + 1, x), (y - 1, x), (y, x + 1), (y, x - 1)):
                            if 0 <= y2 < h and 0 <= x2 < w and grid[y2, x2] and not seen[y2, x2]:
                                seen[y2, x2] = True
                                stack.append((y2, x2))
                    yield cells

    keep = np.zeros_like(b)
    best = max(regions(b), key=len)
    for y, x in best:
        keep[y, x] = True
    # holes: background regions that do not touch the border
    for cells in regions(~keep):
        if not any(y in (0, h - 1) or x in (0, w - 1) for y, x in cells):
            for y, x in cells:
                keep[y, x] = True
    return keep


MASK = {}


def mass_mask(src, S):
    """The tissue's outline at S x S: the one dense region where the light,
    smoothed over a few cells, is thick; specks outside it dropped, holes
    inside it filled, the edge smoothed."""
    if "grid" not in MASK:
        lum = src.max(axis=2)
        im = Image.fromarray((np.clip(lum, 0, 1) * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(12))
        dens = np.asarray(im.resize((184, 184), Image.BOX)).astype(float) / 255
        MASK["grid"] = largest_with_holes_filled(dens > np.percentile(dens, 64))
    g = Image.fromarray(MASK["grid"].astype(np.uint8) * 255).resize((S, S), Image.BILINEAR)
    g = g.filter(ImageFilter.GaussianBlur(S / 90))
    m = np.asarray(g).astype(float) / 255
    return np.clip((m - 0.5) * 4 + 0.5, 0, 1)


def bodies(src, n, sep):
    """The n brightest cell bodies inside the mass, at least sep apart (x, y fractions)."""
    lum = src.max(axis=2)
    im = Image.fromarray((np.clip(lum, 0, 1) * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(5))
    h = lum.shape[0]
    v = np.asarray(im).astype(float) * (mass_mask(src, h) > 0.5)
    yy, xx = np.mgrid[0:h, 0:h]
    pts = []
    for _ in range(n):
        y, x = np.unravel_index(np.argmax(v), v.shape)
        pts.append(((x + 0.5) / h, (y + 0.5) / h))
        v[np.hypot(xx - x, yy - y) < sep * h] = 0
    return pts


def points(S, pts, dot_px):
    """The cells as points: their coverage at S, dot_px output pixels across."""
    yy, xx = (np.mgrid[0:S, 0:S] + 0.5) / S
    dots = np.zeros((S, S))
    for x, y in pts:
        dist = np.hypot(xx - x, yy - y) * S / SS
        dots = np.maximum(dots, np.clip(dot_px / 2 + 0.5 - dist, 0, 1))
    return dots


def draw(level, S, k, inner):
    """The cluster's light, linear RGB at render size S. k: output pixels per
    display pixel (2 for the in-app mark drawn at half size); inner: the
    half width of the space it fills, as a fraction of S."""
    src = source()
    yy, xx = (np.mgrid[0:S, 0:S] + 0.5) / S
    f = np.hypot(xx - 0.5, (yy - 0.5) * 1.15) / (2 * inner)  # 0.5 at the edge
    if level == "full":
        img = resample(src, S)
        # the web outside the mass fades toward the edge of the tile
        fade = np.clip((0.50 - f) / 0.20, 0, 1)
        img = img * (0.25 + 0.75 * fade * fade * (3 - 2 * fade))[..., None]
        return 1 - np.exp(-2.2 * img)
    # smaller: the tissue lifted, inside its own outline, with its brightest
    # cell bodies kept as points where shrinking would wash them out
    m = mass_mask(src, S)
    tex = 1 - np.exp(-(2.6 if level == "small" else 3.2) * resample(src, S))
    if level == "small":
        img = CRIMSON[None, None, :] * (m * 0.5)[..., None] + tex * (m * 0.6)[..., None]
        n, sep, dot = 2, 0.3, 1.4
    else:
        fade = np.clip((0.44 - f) / 0.18, 0, 1)
        img = tex * (0.12 + 0.88 * fade * fade * (3 - 2 * fade))[..., None]
        img = img * (0.25 + 0.75 * m)[..., None] + CRIMSON[None, None, :] * (m * 0.08)[..., None]
        n, sep, dot = 6, 0.16, 1.6
    # brightest first, each dimmer than the last: a few cells blaze, as in
    # the web, rather than an even scatter that reads as seeds
    for i, pt in enumerate(bodies(src, n, sep)):
        dots = points(S, [pt], dot * k)
        ink = CORE * (1 - i / n) + SCARLET * (i / n)
        img = img * (1 - dots[..., None]) + ink[None, None, :] * dots[..., None]
    return img


def reduce(img, px):
    """Linear S x S x C to px x px by box averaging."""
    return np.dstack([
        np.asarray(Image.fromarray(img[..., c].astype(np.float32)).resize((px, px), Image.BOX))
        for c in range(img.shape[2])
    ])


def render(px):
    """The icon at px: the drawing for its size on a black tile with a rim
    one pixel wide."""
    S = px * SS
    cov, d, tw = tile_mask(S, px)
    img = draw(level_of(px), S, 1, tw / S / 2)
    rim = np.clip(1 - np.abs(d + SS / 2) / (SS / 2), 0, 1) * cov
    body = cov * (1 - rim)
    out = (TILE[None, None, :] + img) * body[..., None] + RIM[None, None, :] * rim[..., None]
    small = reduce(np.dstack([out, cov]), px)  # premultiplied
    a = small[..., 3]
    rgb = np.where(a[..., None] > 1e-4, small[..., :3] / np.maximum(a[..., None], 1e-4), 0)
    rgba = np.dstack([lin2srgb(rgb), np.clip(a, 0, 1)])
    return Image.fromarray((rgba * 255 + 0.5).astype(np.uint8))


def mark(display=40, k=2):
    """The in-app mark: the mid drawing with no tile, at k times its display
    size. Its light is its coverage, so on the app's black it looks the same
    as drawn on black."""
    px = display * k
    S = px * SS
    img = reduce(draw("mid", S, k, 0.47), px)
    srgb = lin2srgb(img)
    a = srgb.max(axis=2)
    rgb = np.where(a[..., None] > 1e-4, srgb / np.maximum(a[..., None], 1e-4), 0)
    rgba = np.dstack([rgb, a])
    return Image.fromarray((rgba * 255 + 0.5).astype(np.uint8))


def windows_icon(sizes=(16, 24, 32, 48, 64, 128, 256)):
    """consilium.ico: the 256 px picture as PNG, the smaller ones as bitmaps,
    which every version of Windows draws."""
    parts = []
    for px in sizes:
        im = Image.open(os.path.join(HERE, "png", f"consilium-{px}.png")).convert("RGBA")
        b = io.BytesIO()
        if px == 256:
            im.save(b, "PNG")
        else:
            a = np.asarray(im)[::-1]
            mask = np.packbits(np.pad(a[..., 3] == 0, ((0, 0), (0, -px % 32))), axis=1)
            b.write(struct.pack("<IiiHHIIiiII", 40, px, 2 * px, 1, 32, 0, 0, 0, 0, 0, 0))
            b.write(a[..., [2, 1, 0, 3]].tobytes() + mask.tobytes())
        parts.append((px, b.getvalue()))
    out, at = struct.pack("<HHH", 0, 1, len(parts)), 6 + 16 * len(parts)
    for px, data in parts:
        out += struct.pack("<BBBBHHII", px % 256, px % 256, 0, 0, 1, 32, len(data), at)
        at += len(data)
    with open(os.path.join(HERE, "consilium.ico"), "wb") as f:
        f.write(out + b"".join(data for _, data in parts))


def main():
    os.makedirs(os.path.join(HERE, "png"), exist_ok=True)
    for px in SIZES:
        render(px).save(os.path.join(HERE, "png", f"consilium-{px}.png"))
    mark().save(os.path.join(HERE, "mark.png"))
    windows_icon()
    # where the mark's cells are, for the pulse the app runs over them
    print("mark cells:", [(round(x, 3), round(y, 3)) for x, y in bodies(source(), 6, 0.16)])


if __name__ == "__main__":
    main()
