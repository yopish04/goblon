# Backgrounds for the mockup studio, made from noise (nothing here comes from a photo):
# light and dark wooden planks, concrete, linen, kraft paper and white marble, seen from
# above under soft, even light. The app lays the shirt and its shadow over them and adds
# the studio's soft fall-off of the light.
#
#   python latar.py --out app/src/assets/mockup [--size 2048] [--only kayu,semen]
#
# Needs numpy, scipy and pillow (with WebP).
import argparse
import math
import os
import time

import numpy as np
from PIL import Image, ImageDraw, ImageFilter
from scipy import ndimage

ap = argparse.ArgumentParser()
ap.add_argument('--out', required=True)
ap.add_argument('--size', type=int, default=2048)
ap.add_argument('--quality', type=int, default=82)
ap.add_argument('--only', default='')
A = ap.parse_args()
N = A.size
T0 = time.time()


def log(*a):
    print(f'[{time.time() - T0:5.1f}s]', *a, flush=True)


# ---------------------------------------------------------------- noise
def noise(rng, cy, cx=None, n=N):
    """smooth value noise, n x n, about cy x cx cells (cx: cells along x), -1..1"""
    cx = cy if cx is None else cx
    g = rng.uniform(-1, 1, (int(cy) + 4, int(cx) + 4))
    z = ndimage.zoom(g, ((n + 3 * n / cy) / g.shape[0], (n + 3 * n / cx) / g.shape[1]), order=3, mode='reflect')
    oy, ox = int(1.5 * n / cy), int(1.5 * n / cx)
    z = z[oy:oy + n, ox:ox + n]
    return z / (np.abs(z).max() + 1e-9)


def fbm(rng, cells, octaves=5, gain=0.5, cx_scale=1.0, n=N):
    """fractal noise: octaves of value noise, each twice as fine (cx_scale: stretch)"""
    out = np.zeros((n, n), np.float32)
    amp, tot = 1.0, 0.0
    for o in range(octaves):
        c = cells * 2 ** o
        out += amp * noise(rng, min(c, n / 2), min(c * cx_scale, n / 2), n)
        tot += amp
        amp *= gain
    return out / tot


def warp(a, dx, dy):
    """a sampled at (y + dy, x + dx), bilinear, edges mirrored"""
    n0, n1 = a.shape
    yy, xx = np.mgrid[0:n0, 0:n1].astype(np.float32)
    return ndimage.map_coordinates(a, [yy + dy, xx + dx], order=1, mode='mirror')


def blur(a, s):
    return ndimage.gaussian_filter(a, s, mode='reflect')


def smooth(e0, e1, x):
    t = np.clip((x - e0) / (e1 - e0), 0, 1)
    return t * t * (3 - 2 * t)


def mix(c0, c1, t):
    c0, c1 = np.array(c0, np.float32) / 255, np.array(c1, np.float32) / 255
    t = np.clip(t, 0, 1)[..., None]
    return c0 * (1 - t) + c1 * t


def save(name, rgb):
    img = Image.fromarray((np.clip(rgb, 0, 1) * 255 + 0.5).astype(np.uint8), 'RGB')
    p = os.path.join(A.out, f'latar_{name}.webp')
    img.save(p, 'WEBP', quality=A.quality, method=6)
    log(name, f'{os.path.getsize(p) / 1024:.0f} KB', 'mean', np.round(rgb.reshape(-1, 3).mean(0) * 255).astype(int).tolist())


# ---------------------------------------------------------------- wood
def kayu(seed, light, dark, rows=5, contrast=1.0, tint=0.035):
    """planks running across, staggered end joints: the grain from growth rings cut
    along the board (warped by stretched noise), fine fibres and pores, a little tint
    per board, the seams"""
    rng = np.random.default_rng(seed)
    yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
    ph = N / rows  # plank height
    row = np.minimum((yy // ph).astype(int), rows - 1)
    # boards: each row cut into 1-3 boards at random places
    board = np.zeros((N, N), np.int32)
    cuts = []
    k = 0
    for r in range(rows):
        xs = sorted(rng.uniform(0.1, 1.3, rng.integers(1, 3)) * N - rng.uniform(0, 0.3) * N)
        xs = [x for x in xs if 0.08 * N < x < 0.92 * N]
        edges = [-1e9] + xs + [1e9]
        sel = row == r
        for i in range(len(edges) - 1):
            board[sel & (xx >= edges[i]) & (xx < edges[i + 1])] = k
            k += 1
        cuts.append(xs)
    nb = k
    off = rng.uniform(0, 4000, nb).astype(np.float32)
    ring_k = rng.uniform(0.018, 0.026, nb).astype(np.float32)  # rings per px across the board
    tilt = rng.uniform(-0.02, 0.02, nb).astype(np.float32)
    bend = rng.uniform(7.0, 11.0, nb).astype(np.float32)
    n1 = fbm(rng, 2.5, 4, 0.55, cx_scale=0.35)  # long waves along the board
    n2 = fbm(rng, 9, 3, 0.5, cx_scale=0.15)
    ly = yy - row * ph  # y inside the plank
    t = (ly + off[board] + xx * tilt[board]) * ring_k[board] + bend[board] * n1 + 1.5 * n2
    f = t - np.floor(t)
    # a ring: light early wood, then darker late wood ending sharply
    late = smooth(0.45, 0.85, f) * (1 - smooth(0.90, 1.0, f))
    fib = noise(rng, 700, 14)  # fibres: thin, long
    fib2 = noise(rng, 1000, 60)
    pores = np.clip(noise(rng, 1000, 90) * 2.2 - 1.1, 0, 1) * (1 - late)  # open pores in early wood
    v = 0.50 * late + 0.16 * (0.5 + 0.5 * fib) + 0.08 * (0.5 + 0.5 * fib2) + 0.18 * pores
    v = 0.5 + (v - 0.4) * contrast
    rgb = mix(light, dark, v)
    # board tint and lightness: warmer or paler, never a different colour
    bt = np.abs(rng.normal(0, 1, nb)).astype(np.float32) * tint
    bl = rng.uniform(-0.07, 0.07, nb).astype(np.float32)
    rgb = rgb * (1 + bl[board])[..., None] + (bt[board][..., None] * np.array([1.0, 0.6, 0.2], np.float32))
    rgb *= (1 + 0.03 * fbm(rng, 2, 3))[..., None]
    # seams: a dark gap with a soft shadow under it and a faint light edge above
    shade = np.ones((N, N), np.float32)
    for r in range(1, rows):
        d = yy - r * ph
        shade *= 1 - 0.6 * np.exp(-(d / 1.2) ** 2)
        shade *= 1 - 0.08 * np.exp(-np.maximum(d, 0) / 4.0) * (d > 0)
        shade *= 1 + 0.04 * np.exp(-(np.maximum(-d, 0)) / 3.0) * (d < 0)
    for r, xs in enumerate(cuts):
        sel = row == r
        for x0 in xs:
            d = xx - x0
            shade[sel] *= (1 - 0.55 * np.exp(-(d / 1.1) ** 2))[sel]
    rgb *= shade[..., None]
    return blur3(rgb, 0.5)


# ---------------------------------------------------------------- concrete
def semen(seed):
    rng = np.random.default_rng(seed)
    base = np.array([184, 182, 177], np.float32) / 255
    m = 0.6 * fbm(rng, 2.5, 6, 0.55) + 0.25 * fbm(rng, 12, 4, 0.5) + 0.15 * noise(rng, 500)
    rgb = base * (1 + 0.13 * m)[..., None]
    # cloudy darker patches where it dried slower, a little warm
    patch = smooth(0.2, 0.7, fbm(rng, 2.0, 5, 0.55))
    rgb = rgb * (1 - 0.06 * patch)[..., None] + np.array([0.010, 0.005, -0.004], np.float32) * patch[..., None]
    # pores: small shallow pits, a few larger
    pits = np.zeros((N, N), np.float32)
    k = int(N * N / 2600)
    py, px = rng.integers(0, N, k), rng.integers(0, N, k)
    pits[py, px] = rng.uniform(0.3, 1.0, k)
    big = rng.random(k) < 0.03
    pits_big = np.zeros((N, N), np.float32)
    pits_big[py[big], px[big]] = 1
    pit = blur(pits, 0.7) * 3.0 + blur(pits_big, 1.6) * 9.0
    rgb *= (1 - np.clip(pit, 0, 0.30))[..., None]
    # sand: fine grain
    rgb *= (1 + 0.03 * rng.normal(0, 1, (N, N)).astype(np.float32))[..., None]
    return blur3(rgb, 0.5)


def blur3(rgb, s):
    return np.stack([blur(rgb[..., c], s) for c in range(3)], -1)


# ---------------------------------------------------------------- linen
def linen(seed):
    rng = np.random.default_rng(seed)
    yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
    p = 5.0  # thread spacing, px
    wx = xx + 0.9 * noise(rng, 60, 5)
    wy = yy + 0.9 * noise(rng, 5, 60)
    ix, iy = np.floor(wx / p).astype(int), np.floor(wy / p).astype(int)
    # every thread its own thickness and shade, slubs along it
    tv = rng.normal(0, 1, ix.max() + 2).astype(np.float32)
    th = rng.normal(0, 1, iy.max() + 2).astype(np.float32)
    slub_v = fbm(rng, 140, 2, 0.6, cx_scale=0.03)
    slub_h = fbm(rng, 4, 2, 0.6, cx_scale=35)
    gv = 0.5 + 0.07 * tv[np.clip(ix, 0, None)] + 0.20 * slub_v
    gh = 0.5 + 0.07 * th[np.clip(iy, 0, None)] + 0.20 * slub_h
    cv = np.cos(math.pi * (wx / p - ix - 0.5)) ** 2  # 1 in a thread's middle
    ch = np.cos(math.pi * (wy / p - iy - 0.5)) ** 2
    top = (ix + iy) % 2 == 0  # plain weave
    v = np.where(top, gv * (0.75 + 0.25 * cv), gh * (0.75 + 0.25 * ch))
    v = blur(v, 0.7)
    base = mix((234, 227, 214), (216, 206, 190), 0.5 + 0.5 * fbm(rng, 5, 4, 0.5))
    rgb = base * (0.90 + 0.18 * v)[..., None]
    cr = fbm(rng, 2.0, 4, 0.5)  # soft creases of the cloth on the table
    rgb *= (1 + 0.045 * cr)[..., None]
    return rgb


# ---------------------------------------------------------------- kraft paper
def kraft(seed):
    rng = np.random.default_rng(seed)
    base = mix((194, 154, 108), (172, 131, 88), 0.5 + 0.6 * fbm(rng, 4, 6, 0.55))
    # fibres: thin strokes, some light some dark
    im = Image.new('L', (N, N), 128)
    dr = ImageDraw.Draw(im)
    for _ in range(int(N * N / 180)):
        x, y = rng.uniform(0, N, 2)
        a = rng.uniform(0, math.pi)
        ln = rng.gamma(2.0, 12.0)
        c = int(np.clip(128 + rng.normal(0, 50), 30, 230))
        dr.line([(x, y), (x + ln * math.cos(a), y + ln * math.sin(a))], fill=c, width=1)
    fibre = (np.asarray(im.filter(ImageFilter.GaussianBlur(0.6)), np.float32) - 128) / 128
    rgb = base * (1 + 0.20 * fibre)[..., None]
    fl = np.zeros((N, N), np.float32)  # a few flecks of darker pulp
    k = int(N * N / 25000)
    fl[rng.integers(0, N, k), rng.integers(0, N, k)] = 1
    rgb *= (1 - np.clip(blur(fl, 1.0) * 5, 0, 0.22))[..., None]
    rgb *= (1 + 0.035 * rng.normal(0, 1, (N, N)).astype(np.float32))[..., None]
    return blur3(rgb, 0.45)


# ---------------------------------------------------------------- marble
def marmer(seed):
    rng = np.random.default_rng(seed)
    yy, xx = np.mgrid[0:N, 0:N].astype(np.float32)
    base = mix((246, 245, 242), (228, 227, 224), 0.5 + 0.5 * fbm(rng, 2.5, 5, 0.55))
    rgb = base * (1 - 0.05 * smooth(0.0, 0.9, 0.5 + 0.5 * fbm(rng, 2.0, 6, 0.6)))[..., None]
    # veins: the level lines of a twice-warped noise, running diagonally, a few of them
    s = 220.0  # px per warp unit
    q1, q2 = fbm(rng, 2.0, 5, 0.5), fbm(rng, 2.0, 5, 0.5)
    r1 = warp(fbm(rng, 2.5, 5, 0.5), 1.6 * s * q1, 1.6 * s * q2)
    r2 = warp(fbm(rng, 2.5, 5, 0.5), 1.6 * s * q2, 1.6 * s * q1)
    f = warp(fbm(rng, 1.6, 6, 0.55), 1.2 * s * r1, 1.2 * s * r2) + (xx + 0.6 * yy) / N * 1.6
    width = 0.006 + 0.014 * (0.5 + 0.5 * fbm(rng, 3, 3, 0.5))
    fade = smooth(-0.2, 0.5, fbm(rng, 2.0, 4, 0.5))
    veins = np.zeros((N, N), np.float32)
    for lv, strength in [(0.35, 1.0), (0.9, 0.75), (1.55, 0.9), (2.2, 0.55)]:
        d = np.abs(f - lv)
        veins = np.maximum(veins, strength * (np.exp(-d / width) + 0.35 * np.exp(-d / (width * 6))))
    veins = np.clip(veins * fade, 0, 1)
    col = np.array([0.50, 0.50, 0.52], np.float32)
    d = (0.55 * veins)[..., None]
    rgb = rgb * (1 - d) + col * d
    rgb = rgb * (1 + 0.008 * rng.normal(0, 1, (N, N)).astype(np.float32))[..., None]
    return blur3(rgb, 0.6)


JOBS = {
    'kayu': lambda: kayu(11, (226, 200, 162), (168, 128, 86), rows=5, contrast=0.9),
    'kayu-gelap': lambda: kayu(23, (118, 82, 56), (58, 38, 26), rows=5, contrast=0.95, tint=0.025),
    'semen': lambda: semen(5),
    'linen': lambda: linen(9),
    'kraft': lambda: kraft(3),
    'marmer': lambda: marmer(17),
}

os.makedirs(A.out, exist_ok=True)
for name, f in JOBS.items():
    if A.only and name not in A.only.split(','):
        continue
    save(name, f())
