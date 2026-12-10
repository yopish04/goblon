# A T-shirt lying flat on a table for the mockup studio: made from its sewing pattern
# (front and back panel, the two layers joined at the side and shoulder seams and rolling
# over a round edge there), given soft folds and rendered with Cycles. Nothing here comes
# from a photo or from anyone else's artwork.
#
# Run with Blender as a Python module (pip install bpy OpenEXR pillow scipy):
#   python kaos3d.py shape  --side depan --dir WORK
#   python kaos3d.py render --side depan --dir WORK --res 2400 --samples 64
#   python kaos3d.py maps   --side depan --dir WORK --out app/src/assets/mockup
#
# The renders: the shirt once with white cloth and once with black cloth (the difference
# is the light that falls on the cloth, the black one is its sheen), the shadow on the
# table as alpha, and where the print can go with the sewing pattern's coordinates (cm)
# at every pixel, so the app can colour the shirt any colour and lay the print onto the
# cloth at its real size, following the folds.
import argparse
import base64
import json
import math
import os
import sys
import time
import zlib

import bpy
import numpy as np
from mathutils import Vector
from mathutils.geometry import delaunay_2d_cdt

ap = argparse.ArgumentParser()
ap.add_argument('stage', choices=['shape', 'render', 'maps'])
ap.add_argument('--side', default='depan', choices=['depan', 'belakang'])
ap.add_argument('--dir', required=True, help='working folder')
ap.add_argument('--out', default='', help='maps: folder for the app files')
ap.add_argument('--res', type=int, default=900)
ap.add_argument('--samples', type=int, default=24)
ap.add_argument('--h', type=float, default=1.1, help='mesh spacing, cm')
ap.add_argument('--seed', type=int, default=7)
ap.add_argument('--gap', type=float, default=0.25, help='cm between the two layers')
ap.add_argument('--folds', type=float, default=1.0, help='strength of the soft folds')
ap.add_argument('--crop', type=float, nargs=4, default=None, help='render: only this part (x0 y0 x1 y1, 0..1 from the top left)')
ap.add_argument('--sun', type=float, nargs=3, default=[38.0, 112.0, 16.0], help='key light: elevation, azimuth (deg, 90 = from the top of the picture), softness (deg)')
A = ap.parse_args(sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else sys.argv[1:])
os.makedirs(A.dir, exist_ok=True)
rng = np.random.default_rng(A.seed)
T0 = time.time()


def log(*a):
    print(f'[{time.time() - T0:6.1f}s]', *a, flush=True)


# ---------------------------------------------------------------- the pattern (cm)
# x from the middle (+ = right in the picture), y down from the top of the shoulders at
# the neck: the numbers of kaosShape('L') in app/src/mockup.js
W, LB = 52.0, 72.0
NH, FD, BD, RIB = 9.2, 9.5, 2.2, 2.1
SH = np.array([W / 2 - 3, 4.6])  # shoulder point
AP = np.array([W / 2, 24.5])  # armpit
TH = math.radians(22)
SL, HO = 19.0, 16.2  # sleeve length, sleeve opening
TE = SH + SL * np.array([math.cos(TH), math.sin(TH)])  # sleeve top end
HE = TE + HO * np.array([-math.sin(TH), math.cos(TH)])  # sleeve hem end
HEM_X = W / 2 + 0.5
# the picture: a square frame around the shirt (kaosBox in mockup.js)
FRAME_X0, FRAME_Y0 = -(TE[0] + 4.5), (-6 + LB + 6) / 2 - (TE[0] + 4.5)
FRAME = 2 * (TE[0] + 4.5)
TOP_FRONT = A.side == 'depan'


def quad(p0, c, p1, n=64):
    t = np.linspace(0, 1, n)[:, None]
    return (1 - t) ** 2 * np.asarray(p0, float) + 2 * (1 - t) * t * np.asarray(c, float) + t ** 2 * np.asarray(p1, float)


def neck_pts(front, inset, a):
    """the neckline family: inset 0 = the seam of the rib, RIB = the opening's edge"""
    d = FD if front else BD
    nh = NH - inset * 0.85
    x = -nh * np.cos(a)
    y = (d - inset) * np.sin(a) ** (0.85 if front else 1.4) + inset * 0.15
    return np.stack([x, y], -1)


def neck(front, inset, n=161):
    return neck_pts(front, inset, np.linspace(0, math.pi, n))


def resample(poly, h):
    poly = np.asarray(poly, float)
    seg = np.linalg.norm(np.diff(poly, axis=0), axis=1)
    s = np.concatenate([[0], np.cumsum(seg)])
    n = max(1, int(round(s[-1] / h)))
    t = np.linspace(0, s[-1], n + 1)
    return np.stack([np.interp(t, s, poly[:, 0]), np.interp(t, s, poly[:, 1])], 1)


def mirror(p):
    q = np.array(p, float)[::-1].copy()
    q[:, 0] *= -1
    return q


def hem_y(x):
    """the body hem (the curve of the pattern's hem)"""
    return LB + 0.65 * (1 - (np.asarray(x) / HEM_X) ** 2)


ARMHOLE = quad(SH, [SH[0] - 1.6, (SH[1] + AP[1]) / 2 - 1.0], AP, 200)  # the set-in sleeve's seam

# ---------------------------------------------------------------- soft folds (cm)
# A shirt laid flat is never quite flat: drag folds from the armpits, a broad wave over
# the lower body, a fold or two in the sleeves. Each fold: a ridge along a curve
# (p0, control, p1) with its height h (cm), width s (cm) and a lean (one side steeper).
FOLDS = {
    True: [  # the front
        ((-22.0, 27.0), (-15.0, 33.0), (-7.0, 45.0), 0.50, 1.10, 0.35),  # drag folds from the armpits
        ((21.0, 29.0), (15.0, 35.0), (9.0, 44.0), 0.45, 1.00, -0.30),
        ((-21.0, 59.0), (-3.0, 55.0), (15.0, 58.5), 0.35, 2.20, 0.20),  # a broad wave low on the body
        ((6.0, 66.0), (13.0, 63.0), (22.0, 62.5), 0.28, 1.10, -0.30),
        ((-15.0, 69.0), (-9.0, 67.5), (-2.0, 69.5), 0.20, 0.90, 0.00),
        ((-24.0, 44.0), (-20.0, 50.0), (-17.0, 56.0), 0.30, 1.00, 0.25),  # by the sides
        ((24.0, 50.0), (20.0, 52.0), (15.0, 55.0), 0.24, 0.90, -0.25),
        ((-12.0, 13.5), (0.0, 12.0), (10.0, 14.0), 0.14, 1.40, 0.00),  # under the collar
        ((-20.0, 8.0), (-16.0, 10.0), (-12.0, 14.0), 0.18, 0.80, 0.30),
        ((-27.0, 16.5), (-31.0, 18.0), (-36.0, 21.5), 0.40, 0.80, 0.30),  # sleeves
        ((27.2, 19.5), (30.5, 22.0), (34.0, 25.5), 0.35, 0.70, -0.30),
        ((29.0, 12.0), (32.0, 14.5), (36.5, 15.5), 0.22, 0.70, 0.20),
    ],
    False: [  # the back
        ((22.0, 27.0), (15.0, 34.0), (8.0, 45.0), 0.48, 1.15, -0.35),
        ((-21.0, 30.0), (-16.0, 36.0), (-11.0, 43.0), 0.42, 0.95, 0.30),
        ((-16.0, 58.0), (1.0, 54.5), (19.0, 59.0), 0.35, 2.30, -0.20),
        ((-22.0, 63.5), (-14.0, 64.0), (-6.0, 67.0), 0.26, 1.10, 0.30),
        ((23.0, 45.0), (19.0, 51.0), (16.0, 57.0), 0.28, 1.00, -0.25),
        ((-10.0, 9.0), (0.0, 8.0), (11.0, 9.5), 0.14, 1.50, 0.00),
        ((27.0, 16.5), (31.0, 18.0), (36.0, 21.5), 0.38, 0.80, -0.30),
        ((-27.2, 19.5), (-30.5, 22.0), (-34.0, 25.5), 0.34, 0.70, 0.30),
        ((-29.0, 12.0), (-32.0, 14.5), (-36.5, 15.5), 0.20, 0.70, -0.20),
    ],
}


def fold_field(u, v, front, outline):
    """the folds' height (cm) at pattern points (u, v); 0 at the outline"""
    from scipy.spatial import cKDTree
    pts = np.stack([u, v], 1)
    z = np.zeros(len(u))
    for p0, c, p1, h, s, lean in FOLDS[front]:
        curve = quad(p0, c, p1, 400)
        tree = cKDTree(curve)
        d, i = tree.query(pts, distance_upper_bound=4 * s)
        hit = np.isfinite(d)
        if not hit.any():
            continue
        ii = i[hit]
        t = ii / (len(curve) - 1)
        tang = np.gradient(curve, axis=0)[ii]
        rel = pts[hit] - curve[ii]
        side = np.sign(rel[:, 0] * tang[:, 1] - rel[:, 1] * tang[:, 0])
        sw = s * (1 + lean * side)
        taper = np.sin(np.pi * t) ** 0.7
        z[hit] += h * taper * np.exp(-0.5 * (d[hit] / sw) ** 2)
    # a broad, low undulation everywhere (never below the flat layer: the layer under it
    # must not show through)
    r = np.random.default_rng(11 if front else 12)
    for _ in range(3):
        a = r.uniform(0, math.pi)
        lam = r.uniform(16, 28)
        z += 0.045 * (1 + np.sin(2 * math.pi * (u * math.cos(a) + v * math.sin(a)) / lam + r.uniform(0, 6.3)))
    dist = cKDTree(outline).query(pts)[0]
    fade = np.clip((dist - 0.4) / 3.0, 0, 1)
    return z * fade * fade * (3 - 2 * fade)


# ---------------------------------------------------------------- stage: shape
def build_pattern(h):
    opening_c = neck(True, RIB)[-1]
    right_top = np.concatenate([
        resample([opening_c, [NH, 0.0]], h * 0.5)[:-1],
        resample(quad([NH, 0], [(NH + SH[0]) / 2, SH[1] * 0.42], SH), h * 0.6)[:-1],
        resample(quad(SH, [(SH[0] + TE[0]) / 2 + 0.2, (SH[1] + TE[1]) / 2 - 0.35], TE), h * 0.6),
    ])
    sleeve_hem = resample([TE, HE], h * 0.6)[1:-1]
    right_side = np.concatenate([
        resample(quad(HE, [AP[0] + 2.4, AP[1] + 1.2], AP), h * 0.6)[:-1],
        resample(quad(AP, [W / 2 + 0.25, (AP[1] + LB) / 2], [HEM_X, LB]), h * 0.6),
    ])
    hem = resample(quad([HEM_X, LB], [0, LB + 1.3], [-HEM_X, LB]), h * 0.6)[1:-1]

    def panel(front):
        opening = resample(neck(front, RIB), h * 0.5)
        seam = resample(neck(front, 0.0), h * 0.5)
        pieces = [
            (opening, False), (right_top[1:], True), (sleeve_hem, False), (right_side, True),
            (hem, False), (mirror(right_side), True), (mirror(sleeve_hem), False), (mirror(right_top)[:-1], True),
        ]
        return pieces, seam

    def inside(pts, poly):
        x, y = pts[:, 0][:, None], pts[:, 1][:, None]
        x0, y0 = poly[:, 0][None], poly[:, 1][None]
        x1, y1 = np.roll(poly[:, 0], -1)[None], np.roll(poly[:, 1], -1)[None]
        c = ((y0 > y) != (y1 > y)) & (x < (x1 - x0) * (y - y0) / (y1 - y0 + 1e-12) + x0)
        return c.sum(1) % 2 == 1

    def seg_dist(pts, a, b):
        out = np.full(len(pts), 1e9)
        for i in range(0, len(a), 256):
            aa, bb = a[i:i + 256], b[i:i + 256]
            ab = bb - aa
            t = np.clip(((pts[:, None, :] - aa[None]) * ab[None]).sum(-1) / ((ab * ab).sum(-1)[None] + 1e-12), 0, 1)
            q = aa[None] + t[..., None] * ab[None]
            out = np.minimum(out, np.linalg.norm(pts[:, None, :] - q, axis=-1).min(1))
        return out

    def triangulate(front):
        pieces, seam = panel(front)
        bnd = np.concatenate([p for p, _ in pieces])
        joined = np.concatenate([np.full(len(p), j) for p, j in pieces])
        xs = np.arange(-50, 50, h)
        ys = np.arange(-2, 80, h * math.sqrt(3) / 2)
        gx, gy = np.meshgrid(xs, ys)
        gx = gx + (np.arange(len(ys))[:, None] % 2) * h / 2
        lat = np.stack([gx.ravel(), gy.ravel()], 1) + rng.uniform(-0.1, 0.1, (gx.size, 2)) * h
        lat = lat[inside(lat, bnd)]
        seam_in = seam[1:-1]
        sa = np.concatenate([bnd, seam[:-1]])
        sb = np.concatenate([np.roll(bnd, -1, 0), seam[1:]])
        # a row of points along the outline, a third of the spacing in: the cloth rolls
        # over the seams within the first few mm, and that needs triangles of the same
        # shape all along the edge (from the lattice alone they vary, and so would the
        # light on the rolled edge: dark teeth every cm or two)
        tan = np.roll(bnd, -1, 0) - np.roll(bnd, 1, 0)
        tan /= np.linalg.norm(tan, axis=1)[:, None]
        nrm = np.stack([-tan[:, 1], tan[:, 0]], 1)
        area = np.sum(bnd[:, 0] * np.roll(bnd[:, 1], -1) - np.roll(bnd[:, 0], -1) * bnd[:, 1])
        if area < 0:
            nrm = -nrm
        row = bnd + nrm * 0.3 * h
        row = row[inside(row, bnd) & (seg_dist(row, sa, sb) > 0.25 * h)]
        keep = []
        for q in row:  # none closer to each other than half the spacing along the edge
            if all(np.hypot(*(q - k)) > 0.3 * h for k in keep[-6:]):
                keep.append(q)
        row = np.array(keep)
        lat = lat[seg_dist(lat, sa, sb) > 0.7 * h]
        verts = np.concatenate([bnd, seam_in, row, lat])
        nb = len(bnd)
        edges = [(i, (i + 1) % nb) for i in range(nb)]
        edges += [(nb + i, nb + i + 1) for i in range(len(seam_in) - 1)]
        r = delaunay_2d_cdt([Vector(v) for v in verts], edges, [list(range(nb))], 1, 1e-6, True)
        out_v = np.array([[v.x, v.y] for v in r[0]])
        assert len(out_v) == len(verts) and np.allclose(out_v, verts), 'the triangulation moved points'
        kind = np.concatenate([np.where(joined, 1, 0), np.full(len(seam_in), 2), np.full(len(row) + len(lat), 2)])
        return verts, np.array(r[2]), kind, nb

    return triangulate


def rib_test(front, p):
    """inside the rib band (between the opening and the seam)?"""
    d = FD if front else BD
    x, y = p[..., 0], p[..., 1]
    a = np.arccos(np.clip(-x / NH, -1, 1))
    ys = d * np.sin(a) ** (0.85 if front else 1.4)
    return (np.abs(x) < NH) & (y < ys)


# the two layers above the table (cm), and the round edge where they are sewn together
ZB = 0.12
ZT = ZB + A.gap
ZJ = (ZT + ZB) / 2


def round_edge(d):
    """0 at a joined seam (d, cm) up to 1 (flat) at 2.5 gaps in from it, like a quarter
    circle: the cloth folding over the seam"""
    return np.sqrt(1 - (1 - np.clip(d / (2.5 * A.gap), 0, 1)) ** 2)


def shape():
    """the shirt lying flat: both layers cut from the pattern and laid on the table, the
    top one rolling down to the joined seams over a round edge (cloth folded over), the
    bottom one up to them; the folds are added when it is rendered"""
    from scipy.spatial import cKDTree
    tri = build_pattern(A.h)
    tv, tf, tk, tnb = tri(TOP_FRONT)
    bv, bf, bk, bnb = tri(not TOP_FRONT)
    key = lambda p: (round(float(p[0]), 4), round(float(p[1]), 4))
    pos, zs, index = [], [], {}

    def add(p, z, joined):
        if joined and key(p) in index:
            return index[key(p)]
        pos.append((float(p[0]), float(p[1])))
        zs.append(z)
        if joined:
            index[key(p)] = len(pos) - 1
        return len(pos) - 1

    dt = round_edge(cKDTree(tv[tk == 1]).query(tv)[0])
    db = round_edge(cKDTree(bv[bk == 1]).query(bv)[0])
    tmap = [add(p, ZJ if k == 1 else ZJ + (ZT - ZJ) * r, k == 1) for p, k, r in zip(tv, tk, dt)]
    bmap = [add(p, ZJ if k == 1 else ZJ - (ZJ - ZB) * r, k == 1) for p, k, r in zip(bv, bk, db)]
    pos = np.array(pos)
    faces, part = [], []
    for f in tf:
        faces.append([tmap[i] for i in f])
        part.append(1 if rib_test(TOP_FRONT, tv[f].mean(0)) else 0)
    for f in bf:
        faces.append([bmap[i] for i in f])
        part.append(3 if rib_test(not TOP_FRONT, bv[f].mean(0)) else 2)
    faces, part = np.array(faces), np.array(part)
    # the top layer faces up, the bottom one down (seen from above: x right, -y up)
    q = np.stack([pos[:, 0], -pos[:, 1]], 1)[faces]
    area = (q[:, 1, 0] - q[:, 0, 0]) * (q[:, 2, 1] - q[:, 0, 1]) - (q[:, 2, 0] - q[:, 0, 0]) * (q[:, 1, 1] - q[:, 0, 1])
    flip = (area > 0) != (part < 2)
    faces[flip] = faces[flip][:, ::-1]
    co = np.stack([pos[:, 0] / 100, -pos[:, 1] / 100, np.array(zs) / 100], 1)
    np.savez(os.path.join(A.dir, f'sim_{A.side}.npz'), co=co, faces=faces, part=part, uv=pos)
    log('vertices', len(pos), 'faces', len(faces), 'joined', len(index), 'z %.2f..%.2f mm' % (co[:, 2].min() * 1000, co[:, 2].max() * 1000))


# ---------------------------------------------------------------- detail (height, mm)
PXCM = 20
DX0, DY0, DSPAN = -51.2, -12.4, 102.4


def gauss(d, w):
    return np.exp(-0.5 * (d / w) ** 2)


def stitches(along, dist, at, length=0.36):
    """a row of stitches: raised threads with the needle holes between them"""
    ph = (along / length) % 1.0
    thread = np.where(ph < 0.82, 1.0, -0.6)
    return thread * gauss(dist - at, 0.035)


def detail_map(front, outside):
    """height (mm) over the pattern for one panel: the outside of the top layer or the
    inside of the bottom one (seen through the neck)"""
    n = int(DSPAN * PXCM)
    c = (np.arange(n) + 0.5) / PXCM
    x, y = np.meshgrid(DX0 + c, DY0 + c)
    hgt = np.zeros_like(x)
    # body hem: folded up 2.5 cm, twin-needle stitched
    dh = hem_y(x) - y
    body = np.abs(x) < HEM_X + 1
    band = body & (dh > -0.5) & (dh < 3.0)
    hgt += np.where(band, 0.28 * np.clip((2.55 - dh) / 0.25, 0, 1) * (dh > 0), 0)
    hgt -= np.where(band & (dh < 0.35) & (dh > 0), 0.25 * (1 - dh / 0.35) ** 2, 0)
    if outside:
        hgt += np.where(band, 0.22 * (stitches(x, dh, 1.75) + stitches(x + 0.17, dh, 2.38)), 0)
    # sleeve hems
    for sx in (1, -1):
        px = x * sx
        dl = (HE - TE) / np.linalg.norm(HE - TE)
        nin = -np.array([math.cos(TH), math.sin(TH)])
        t = (px - TE[0]) * dl[0] + (y - TE[1]) * dl[1]
        d = (px - TE[0]) * nin[0] + (y - TE[1]) * nin[1]
        b = (t > -0.5) & (t < HO + 0.5) & (d > -0.5) & (d < 3.0)
        hgt += np.where(b, 0.28 * np.clip((2.55 - d) / 0.25, 0, 1) * (d > 0), 0)
        hgt -= np.where(b & (d < 0.35) & (d > 0), 0.25 * (1 - d / 0.35) ** 2, 0)
        if outside:
            hgt += np.where(b, 0.22 * (stitches(t, d, 1.75) + stitches(t + 0.17, d, 2.38)), 0)
    # the armhole seams (outside: a fine groove with the seam allowance pressed outwards)
    if outside:
        from scipy.spatial import cKDTree
        for sx in (1, -1):
            curve = ARMHOLE * np.array([sx, 1])
            tree = cKDTree(curve)
            near = (np.abs(x - sx * 24) < 6) & (y > 2) & (y < 27)
            dd, ii = tree.query(np.stack([x[near], y[near]], 1))
            # which side: the sleeve is away from the middle
            tang = np.gradient(curve, axis=0)[ii]
            rel = np.stack([x[near], y[near]], 1) - curve[ii]
            side = np.sign(rel[:, 0] * tang[:, 1] - rel[:, 1] * tang[:, 0]) * sx
            v = -0.35 * gauss(dd, 0.05) + 0.12 * np.clip(1 - dd / 0.7, 0, 1) * (side < 0)
            hgt[near] += v
    # the collar: rib knit between the opening and the seam
    from scipy.spatial import cKDTree
    aa = np.linspace(0, math.pi, 900)
    ss = np.linspace(-1.5, RIB + 2.0, 120)
    pts = np.concatenate([neck_pts(front, s, aa) for s in ss])
    ai = np.tile(aa, len(ss))
    si = np.repeat(ss, len(aa))
    seam = neck_pts(front, 0.0, aa)
    arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(seam, axis=0), axis=1))])
    tree = cKDTree(pts)
    zone = (np.abs(x) < NH + 2.5) & (y > -2) & (y < (FD if front else BD) + 2.5)
    dd, ii = tree.query(np.stack([x[zone], y[zone]], 1))
    s = RIB - si[ii]  # 0 at the opening .. RIB at the seam .. beyond: the body
    al = np.interp(ai[ii], aa, arc)
    v = np.zeros_like(s)
    rib = (s >= 0) & (s <= RIB)
    v += np.where(rib, 0.2 * np.cos(2 * math.pi * al / 0.2), 0)
    v -= np.where(rib & (s < 0.45), 0.3 * (1 - s / 0.45) ** 2, 0)
    v -= 0.4 * gauss(s - RIB, 0.05)
    if outside:
        v += np.where((s > RIB) & (s < RIB + 0.8), 0.14, 0)
        v += 0.2 * stitches(al, s, RIB + 0.22) + 0.2 * stitches(al + 0.17, s, RIB + 0.62)
    elif not front:
        # inside of the back: the neck tape over the seam, stitched along its edges
        tape = (s > RIB - 0.15) & (s < RIB + 1.0)
        v += np.where(tape, 0.3 + 0.05 * np.cos(2 * math.pi * al / 0.07), 0)
        v += 0.2 * stitches(al, s, RIB + 0.9)
    v[dd > 0.5] = 0
    hgt[zone] += v
    return hgt


# ---------------------------------------------------------------- stage: render
def render():
    d = np.load(os.path.join(A.dir, f'sim_{A.side}.npz'))
    co, fac, part, uvp = d['co'], d['faces'], d['part'], d['uv']
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scn = bpy.context.scene
    me = bpy.data.meshes.new('kaos')
    me.from_pydata(co.tolist(), [], fac.tolist())
    me.update()
    uvl = me.uv_layers.new(name='pattern')
    li = np.array([l.vertex_index for l in me.loops])
    uvl.data.foreach_set('uv', uvp[li].astype(np.float32).ravel())
    me.polygons.foreach_set('material_index', part.astype(np.int32))
    me.polygons.foreach_set('use_smooth', np.ones(len(part), bool))
    obj = bpy.data.objects.new('kaos', me)
    scn.collection.objects.link(obj)
    # finer mesh first, so the folds are round; the joined seams (the shirt's outline)
    # creased, so smoothing does not pull them in unevenly
    tv_ = np.zeros(len(co), bool)
    bv_ = np.zeros(len(co), bool)
    tv_[np.unique(fac[part < 2])] = True
    bv_[np.unique(fac[part >= 2])] = True
    jv = tv_ & bv_
    ev = np.empty(len(me.edges) * 2, np.int32)
    me.edges.foreach_get('vertices', ev)
    ev = ev.reshape(-1, 2)
    ca = me.attributes.get('crease_edge') or me.attributes.new('crease_edge', 'FLOAT', 'EDGE')
    ca.data.foreach_set('value', (jv[ev[:, 0]] & jv[ev[:, 1]]).astype(np.float32))
    pre = obj.modifiers.new('pre', 'SUBSURF')
    pre.levels = pre.render_levels = 2
    me2 = bpy.data.meshes.new_from_object(obj.evaluated_get(bpy.context.evaluated_depsgraph_get()))
    obj.modifiers.remove(pre)
    obj.data = me2
    me = me2
    nv = len(me.vertices)
    vco = np.empty(nv * 3, np.float32)
    me.vertices.foreach_get('co', vco)
    vco = vco.reshape(-1, 3)
    luv = np.empty(len(me.loops) * 2, np.float32)
    me.uv_layers['pattern'].data.foreach_get('uv', luv)
    lvi = np.empty(len(me.loops), np.int32)
    me.loops.foreach_get('vertex_index', lvi)
    vuv = np.zeros((nv, 2), np.float32)
    vuv[lvi] = luv.reshape(-1, 2)
    fmat = np.empty(len(me.polygons), np.int32)
    me.polygons.foreach_get('material_index', fmat)
    ls = np.empty(len(me.polygons), np.int32)
    me.polygons.foreach_get('loop_start', ls)
    lt = np.empty(len(me.polygons), np.int32)
    me.polygons.foreach_get('loop_total', lt)
    lmat = np.repeat(fmat, lt)
    in_top = np.zeros(nv, bool)
    in_bot = np.zeros(nv, bool)
    in_top[lvi[lmat < 2]] = True
    in_bot[lvi[lmat >= 2]] = True
    top = in_top & ~in_bot
    edges = np.empty(len(me.edges) * 2, np.int32)
    me.edges.foreach_get('vertices', edges)
    edges = edges.reshape(-1, 2)
    # the round edge once more on the finer mesh, from the distance to the joined seams:
    # on the coarse mesh it is a single row of triangles, and smoothing that leaves dents
    # along the outline, one at every vertex of the seam
    from scipy.spatial import cKDTree
    seam = in_top & in_bot
    se = edges[seam[edges[:, 0]] & seam[edges[:, 1]]]
    t = np.linspace(0, 1, 9)[None, :, None]
    sp = (vuv[se[:, 0]][:, None] * (1 - t) + vuv[se[:, 1]][:, None] * t).reshape(-1, 2)
    dseam = cKDTree(sp).query(vuv)[0]
    r = round_edge(dseam)
    vco[:, 2] = np.where(seam, ZJ, np.where(in_top, ZJ + (ZT - ZJ) * r, ZJ - (ZJ - ZB) * r)) / 100
    # the outline of the top layer in pattern cm: its vertices next to the other layer or
    # on an open edge
    ecount = np.zeros(len(edges), np.int32)
    ekey = {tuple(sorted(e)): k for k, e in enumerate(edges.tolist())}
    for f0, n in zip(ls, lt):
        vv = lvi[f0:f0 + n]
        for a_, b_ in zip(vv, np.roll(vv, -1)):
            ecount[ekey[(min(a_, b_), max(a_, b_))]] += 1
    open_v = np.unique(edges[ecount == 1])
    rim = np.concatenate([np.nonzero(in_top & in_bot)[0], open_v[in_top[open_v]]])
    dz = fold_field(vuv[top, 0], vuv[top, 1], TOP_FRONT, vuv[rim]) * A.folds
    vco[top, 2] += dz / 100
    me.vertices.foreach_set('co', vco.ravel())
    me.update()
    log('folds: %d vertices lifted, max %.2f mm' % (top.sum(), dz.max() * 10))
    # the cloth's thickness, none at the joined seams: there the two layers meet edge on
    # (the normals lie flat), and a full thickness would push the inside of one layer
    # through the other, a row of dark teeth along the outline
    vg = obj.vertex_groups.new(name='thick')
    w = np.clip(dseam / (2.5 * A.gap), 0, 1)
    for k in np.unique(np.round(w, 2)):
        vg.add(np.nonzero(np.round(w, 2) == k)[0].tolist(), float(k), 'REPLACE')
    so = obj.modifiers.new('solid', 'SOLIDIFY')
    so.thickness = 0.0011
    so.vertex_group = 'thick'
    so.thickness_vertex_group = 0.0
    so.offset = -1
    so.material_offset = 4
    so.material_offset_rim = 8
    so.use_rim = True

    # detail maps (top: outside of the shown panel; bottom: inside of the other one)
    def image(name, hgt):
        img = bpy.data.images.new(name, hgt.shape[1], hgt.shape[0], alpha=False, float_buffer=True)
        img.colorspace_settings.name = 'Non-Color'
        px = np.repeat(hgt[::-1, :, None], 4, 2).astype(np.float32)
        px[..., 3] = 1
        img.pixels.foreach_set(px.ravel())
        img.pack()
        return img

    log('detail maps')
    det_top = image('det_top', detail_map(TOP_FRONT, True))
    det_bot = image('det_bot', detail_map(not TOP_FRONT, False))
    vl = scn.view_layers[0]
    for name, kind in (('pm', 'VALUE'), ('uv', 'COLOR')):
        a = vl.aovs.add()
        a.name = name
        a.type = kind
    mats = []
    for slot in range(12):
        base = slot % 4
        printable = slot == 0
        top = base in (0, 1)
        m = bpy.data.materials.new(f'cloth{slot}')
        m.use_nodes = True
        nt = m.node_tree
        N, Lk = nt.nodes, nt.links
        bsdf = N.get('Principled BSDF')
        bsdf.inputs['Roughness'].default_value = 0.82
        bsdf.inputs['Sheen Weight'].default_value = 0.55
        bsdf.inputs['Sheen Roughness'].default_value = 0.45
        bsdf.inputs['Specular IOR Level'].default_value = 0.3
        tc = N.new('ShaderNodeTexCoord')
        uvn = N.new('ShaderNodeUVMap')
        uvn.uv_map = 'pattern'
        mp = N.new('ShaderNodeMapping')
        mp.inputs['Location'].default_value = (-DX0 / DSPAN, (DY0 + DSPAN) / DSPAN, 0)
        mp.inputs['Scale'].default_value = (1 / DSPAN, -1 / DSPAN, 1)
        Lk.new(uvn.outputs['UV'], mp.inputs['Vector'])
        tex = N.new('ShaderNodeTexImage')
        tex.image = det_top if top else det_bot
        tex.interpolation = 'Cubic'
        tex.extension = 'EXTEND'
        Lk.new(mp.outputs['Vector'], tex.inputs['Vector'])
        noise = N.new('ShaderNodeTexNoise')
        noise.inputs['Scale'].default_value = 900.0  # object space, metres: ~1 mm grain
        noise.inputs['Detail'].default_value = 3.0
        Lk.new(tc.outputs['Object'], noise.inputs['Vector'])
        mix = N.new('ShaderNodeMath')
        mix.operation = 'MULTIPLY_ADD'
        mix.inputs[1].default_value = 0.18
        Lk.new(noise.outputs['Fac'], mix.inputs[0])
        Lk.new(tex.outputs['Color'], mix.inputs[2])
        bump = N.new('ShaderNodeBump')
        bump.inputs['Distance'].default_value = 0.0012
        Lk.new(mix.outputs[0], bump.inputs['Height'])
        Lk.new(bump.outputs['Normal'], bsdf.inputs['Normal'])
        if printable:
            geo = N.new('ShaderNodeNewGeometry')
            inv = N.new('ShaderNodeMath')
            inv.operation = 'SUBTRACT'
            inv.inputs[0].default_value = 1.0
            Lk.new(geo.outputs['Backfacing'], inv.inputs[1])
            o1 = N.new('ShaderNodeOutputAOV')
            o1.aov_name = 'pm'
            Lk.new(inv.outputs[0], o1.inputs['Value'])
            sc = N.new('ShaderNodeVectorMath')
            sc.operation = 'SCALE'
            Lk.new(uvn.outputs['UV'], sc.inputs[0])
            Lk.new(inv.outputs[0], sc.inputs['Scale'])
            o2 = N.new('ShaderNodeOutputAOV')
            o2.aov_name = 'uv'
            Lk.new(sc.outputs[0], o2.inputs['Color'])
        mats.append(m)
        obj.data.materials.append(m)

    # the table (shadow only), the camera above, soft window light
    bpy.ops.mesh.primitive_plane_add(size=4, location=(0, -0.36, 0))
    table = bpy.context.active_object
    table.is_shadow_catcher = True
    cam = bpy.data.cameras.new('cam')
    cam.type = 'ORTHO'
    cam.ortho_scale = FRAME / 100
    cob = bpy.data.objects.new('cam', cam)
    cx, cy = (FRAME_X0 + FRAME / 2) / 100, -(FRAME_Y0 + FRAME / 2) / 100
    cob.location = (cx, cy, 2.0)
    scn.collection.objects.link(cob)
    scn.camera = cob
    # window light: far away, soft (a sun with an angle), from the upper left; the room
    # fills the rest. Even over the whole shirt, so the folds carry the shading
    el, az, soft = (math.radians(v) for v in A.sun)
    sun = bpy.data.lights.new('key', 'SUN')
    sun.angle = soft
    sun.energy = 3.2
    so_ = bpy.data.objects.new('key', sun)
    d = Vector((math.cos(el) * math.cos(az), math.cos(el) * math.sin(az), math.sin(el)))  # towards the light
    so_.rotation_euler = (-d).to_track_quat('-Z', 'Y').to_euler()
    scn.collection.objects.link(so_)
    world = bpy.data.worlds.new('w')
    world.use_nodes = True
    bg = world.node_tree.nodes['Background']
    bg.inputs['Color'].default_value = (1, 1, 1, 1)
    bg.inputs['Strength'].default_value = 0.30
    scn.world = world
    scn.render.engine = 'CYCLES'
    scn.cycles.device = 'CPU'
    scn.cycles.samples = A.samples
    scn.cycles.use_adaptive_sampling = True
    scn.cycles.use_denoising = True
    scn.cycles.seed = 3
    scn.render.film_transparent = True
    scn.render.resolution_x = scn.render.resolution_y = A.res
    scn.render.resolution_percentage = 100
    if A.crop:
        x0, y0, x1, y1 = A.crop
        scn.render.use_border = True
        scn.render.use_crop_to_border = True
        scn.render.border_min_x, scn.render.border_max_x = x0, x1
        scn.render.border_min_y, scn.render.border_max_y = 1 - y1, 1 - y0
    scn.view_settings.view_transform = 'Standard'
    st = scn.render.image_settings
    st.media_type = 'MULTI_LAYER_IMAGE'
    st.file_format = 'OPEN_EXR_MULTILAYER'
    st.color_depth = '32'
    st.exr_codec = 'ZIP'
    for tag, base in (('W', 1.0), ('B', 0.0)):
        for m in mats:
            m.node_tree.nodes.get('Principled BSDF').inputs['Base Color'].default_value = (base, base, base, 1)
        scn.render.filepath = os.path.join(A.dir, f'{tag}_{A.side}{"_crop" if A.crop else ""}.exr')
        log('render', tag, A.res, A.samples)
        bpy.ops.render.render(write_still=True)
    log('rendered')


# ---------------------------------------------------------------- stage: maps
def read_exr(path):
    import OpenEXR
    out = {}
    with OpenEXR.File(path, separate_channels=True) as f:
        for part in f.parts:  # Blender writes each pass as its own part
            for k, v in part.channels.items():
                out[k] = np.array(v.pixels, dtype=np.float32)
    return out


UV_Q, UV0 = 100.0, -64.0  # uv grid: (cm - UV0) * UV_Q as integers (0.1 mm)
LUMA = np.array([0.2126, 0.7152, 0.0722], np.float32)


def maps():
    from PIL import Image
    from scipy import ndimage
    w = read_exr(os.path.join(A.dir, f'W_{A.side}.exr'))
    b = read_exr(os.path.join(A.dir, f'B_{A.side}.exr'))
    rgb = lambda d: np.stack([d['ViewLayer.Combined.' + c] for c in 'RGB'], -1)
    Wc, Bc = rgb(w), rgb(b)
    res = Wc.shape[0]
    D = np.maximum((Wc - Bc) @ LUMA, 0)  # light on the cloth (premultiplied by coverage)
    G = np.maximum(Bc @ LUMA, 0)  # sheen and gloss
    Aw = np.clip(w['ViewLayer.Combined.A'], 0, 1)
    Ab = np.clip(b['ViewLayer.Combined.A'], 0, 1)
    pm = np.clip(w['ViewLayer.pm.X'], 0, 1)
    with np.errstate(invalid='ignore', divide='ignore'):
        U = np.where(pm > 1e-3, w['ViewLayer.uv.R'] / pm, np.nan)
        V = np.where(pm > 1e-3, w['ViewLayer.uv.G'] / pm, np.nan)
    full = pm > 0.999
    # the light in the middle of the chest (where prints go) is 1: there the shirt and the
    # print show the colours as picked
    chest = full & (np.abs(U) < 13) & (V > (FD if TOP_FRONT else BD) + 6) & (V < 50)
    ref = float(np.median(D[chest]))
    # the sheen is nearly the same everywhere on flat cloth (~2 % of the light): as a veil
    # it turns a black shirt charcoal and lifts dark inks. Most of it goes; what is left is
    # where it differs, on the folds and the rolled edges
    g0 = 0.9 * float(np.median(G[chest]))
    G = np.maximum(G - g0 * Ab, 0)
    Dn, Gn = D / ref, G / ref
    dmax = float(np.ceil(np.percentile(Dn[Aw > 0.5], 99.995) * 100) / 100)
    gmax = float(np.ceil(np.percentile(Gn[Aw > 0.5], 99.995) * 1000) / 1000)
    log('ref %.4f  shade p1/50/99 %s  dmax %.2f  sheen veil %.4f taken off, gmax %.3f' % (
        ref, np.percentile(Dn[full], [1, 50, 99]).round(3), dmax, g0 / ref, gmax))
    e8 = lambda x, m: np.round(255 * np.sqrt(np.clip(x / m, 0, 1))).astype(np.uint8)
    out = A.out or os.path.join(A.dir, 'app')
    os.makedirs(out, exist_ok=True)
    tag = f'kaos3d_{A.side}'
    Image.fromarray(e8(Dn, dmax), 'L').save(os.path.join(out, f'{tag}_shade.webp'), quality=92, method=6)
    Image.fromarray(e8(Gn, gmax), 'L').save(os.path.join(out, f'{tag}_gloss.webp'), quality=88, method=6)
    m8 = lambda x: np.round(255 * np.clip(x, 0, 1)).astype(np.uint8)
    Image.fromarray(np.stack([m8(Ab), m8(Aw), m8(pm)], -1), 'RGB').save(os.path.join(out, f'{tag}_mask.png'), optimize=True)
    # the pattern coordinates on a coarse grid (every ST px), filled outward from the
    # printable cloth so that interpolating near its edge stays sane
    ST = 4
    ok = pm > 0.5
    _, (iy, ix) = ndimage.distance_transform_edt(~ok, return_indices=True)
    Uf, Vf = U[iy, ix], V[iy, ix]
    gi = np.minimum(np.arange(0, res + ST, ST), res - 1)
    gu = np.round((Uf[np.ix_(gi, gi)] - UV0) * UV_Q).astype(np.int32)
    gv = np.round((Vf[np.ix_(gi, gi)] - UV0) * UV_Q).astype(np.int32)
    assert gu.min() >= 0 and gv.min() >= 0 and max(gu.max(), gv.max()) < 65536
    # stored as differences along each row (small numbers that pack well), u rows then v,
    # in the json file (as base64: web hosts serve json, not every binary file type)
    diff = lambda g: np.concatenate([g[:, :1], np.diff(g, axis=1)], 1).astype(np.int16)
    raw = np.concatenate([diff(gu).ravel(), diff(gv).ravel()]).tobytes()
    uvz = zlib.compress(raw, 9)
    # how far the coarse grid is from the full one, in render px, where print can go
    py, px = np.nonzero(ok)
    gy, gx = py / ST, px / ST
    j0, i0 = np.minimum(gy.astype(int), len(gi) - 2), np.minimum(gx.astype(int), len(gi) - 2)
    fy, fx = gy - j0, gx - i0
    bil = lambda g: ((g[j0, i0] * (1 - fx) + g[j0, i0 + 1] * fx) * (1 - fy) + (g[j0 + 1, i0] * (1 - fx) + g[j0 + 1, i0 + 1] * fx) * fy) / UV_Q + UV0
    pxcm = res / FRAME
    err = np.hypot(bil(gu) - U[ok], bil(gv) - V[ok]) * pxcm
    log('uv grid %dx%d, %d bytes; error px p50 %.3f p99 %.3f p99.9 %.3f max %.2f' % (
        len(gi), len(gi), len(uvz), *np.percentile(err, [50, 99, 99.9]), err.max()))
    meta = dict(side=A.side, res=res, frame=dict(x0=FRAME_X0, y0=FRAME_Y0, side=FRAME), shape=dict(W=W, Lb=LB),
                shade=dict(max=dmax, enc='sqrt'), gloss=dict(max=gmax, enc='sqrt', veil=round(g0 / ref, 5)),
                uv=dict(step=ST, n=len(gi), q=UV_Q, o=UV0, enc='base64 of zlib int16 row-diff, u then v',
                        data=base64.b64encode(uvz).decode('ascii')),
                ref=ref)
    with open(os.path.join(out, f'{tag}.json'), 'w') as f:
        json.dump(meta, f, indent=1)
    for k in sorted(os.listdir(out)):
        if k.startswith(tag):
            log('  %-28s %8d' % (k, os.path.getsize(os.path.join(out, k))))

    # previews: a few shirt colours on a light table, with a test print on the chest
    def lin(h):
        v = np.array([int(h[i:i + 2], 16) for i in (1, 3, 5)]) / 255
        return np.where(v <= 0.04045, v / 12.92, ((v + 0.055) / 1.055) ** 2.4)

    def srgb(x):
        x = np.clip(x, 0, 1)
        return np.round(255 * np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055)).astype(np.uint8)

    # dequantised maps, as the app will see them
    Dq = (e8(Dn, dmax) / 255.0) ** 2 * dmax
    Gq = (e8(Gn, gmax) / 255.0) ** 2 * gmax
    # the test print: 30 x 30 cm, 7 cm below the collar seam, a grid of 2 cm squares
    top = (FD if TOP_FRONT else BD) + 7
    pu, pv = (U + 15) / 30, (V - top) / 30
    inside = ok & (pu >= 0) & (pu < 1) & (pv >= 0) & (pv < 1)
    cell = (np.floor(np.nan_to_num(pu) * 15).astype(int) + np.floor(np.nan_to_num(pv) * 15).astype(int)) % 2
    ring = np.abs(np.hypot(np.nan_to_num(pu) - 0.5, np.nan_to_num(pv) - 0.5) - 0.3) < 0.02
    ink = np.where(ring[..., None], lin('#f2c230'), np.where(cell[..., None] == 1, lin('#c8102e'), lin('#f4f4f2')))
    ia = (inside * pm)[..., None]
    bg = lin('#efede8')
    tiles = []
    for name in ('#ffffff', '#101010', '#1f2a44', '#9a9a9a', '#b22234', '#2e6b3a'):
        c = np.maximum(lin(name), 0.0095)
        Al = Ab + (Aw - Ab) * float(c @ LUMA)
        shirt = c * Dq[..., None] + Gq[..., None]
        printed = ink * Dq[..., None] + 0.8 * Gq[..., None]
        x = shirt * (1 - ia) + printed * ia
        x = np.where(x <= 0.85, x, 0.85 + 0.15 * np.tanh((x - 0.85) / 0.15))  # as the app: a soft shoulder
        o = x + (1 - Al[..., None]) * bg
        tiles.append(srgb(o))
    sheet = np.concatenate([np.concatenate(tiles[:3], 1), np.concatenate(tiles[3:], 1)], 0)
    Image.fromarray(sheet).save(os.path.join(A.dir, f'look_{A.side}.png'))
    log('preview', os.path.join(A.dir, f'look_{A.side}.png'))


if A.stage == 'shape':
    shape()
elif A.stage == 'render':
    render()
else:
    maps()
