# More clothes for the mockup studio, lying flat on a table like the T-shirt of
# kaos3d.py and made the same way: from their sewing pattern (front and back panel, the
# two layers joined at the seams and rolling over a round edge there), given soft
# folds, hems, rib and stitches, and rendered with Cycles. Nothing here comes from a
# photo or from anyone else's artwork.
#
#   croptop   a women's cropped tee (short: the navel shows when worn), size M
#   lekbong   a sleeveless tank top with deep armholes ("lengan bolong"), size L
#   lengan    a long-sleeved tee, the arms laid down along the body, size L
#   crewneck  a crewneck sweatshirt (thick fleece, rib collar, cuffs and waistband), size L
#   hoodie    a pullover hoodie (fleece, a hood with drawcords through eyelets, a
#             kangaroo pocket, rib cuffs and waistband), size L
#   zipper    the same hoodie opening down the front with a zip, a pocket either side, size L
#
# Run with Blender as a Python module (pip install bpy OpenEXR pillow scipy):
#   python pakaian3d.py plan   --garment croptop --dir WORK            (the pattern, a quick relief)
#   python pakaian3d.py shape  --garment croptop --side depan --dir WORK
#   python pakaian3d.py render --garment croptop --side depan --dir WORK --res 2400 --samples 64
#   python pakaian3d.py maps   --garment croptop --side depan --dir WORK --out app/src/assets/mockup
#
# The renders and maps are those of kaos3d.py (see there): the garment once with white
# cloth and once with black, the shadow as alpha, and the sewing pattern's coordinates
# (cm) at every pixel where a print can go.
import argparse
import base64
import json
import math
import os
import sys
import time
import zlib

import numpy as np

ap = argparse.ArgumentParser()
ap.add_argument('stage', choices=['plan', 'shape', 'render', 'maps'])
ap.add_argument('--garment', required=True)
ap.add_argument('--side', default='depan', choices=['depan', 'belakang'])
ap.add_argument('--dir', required=True, help='working folder')
ap.add_argument('--out', default='', help='maps: folder for the app files')
ap.add_argument('--res', type=int, default=900)
ap.add_argument('--samples', type=int, default=24)
ap.add_argument('--h', type=float, default=1.1, help='mesh spacing, cm')
ap.add_argument('--seed', type=int, default=7)
ap.add_argument('--folds', type=float, default=1.0, help='strength of the soft folds')
ap.add_argument('--sun', type=float, nargs=3, default=[38.0, 112.0, 16.0], help='key light: elevation, azimuth (deg, 90 = from the top of the picture), softness (deg)')
A = ap.parse_args(sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else sys.argv[1:])
os.makedirs(A.dir, exist_ok=True)
rng = np.random.default_rng(A.seed)
T0 = time.time()


def log(*a):
    print(f'[{time.time() - T0:6.1f}s]', *a, flush=True)


# ---------------------------------------------------------------- the garments (cm)
# x from the middle (+ = right in the picture), y down from the top of the shoulders at
# the neck. W: chest width laid flat, LB: length from the shoulder at the neck to the
# hem. The neck: NH half its width at the seam, FD / BD the front / back drop, RIB the
# collar rib (or the binding of a tank top). SH the shoulder point, AP the armpit.
SPECS = {
    'croptop': dict(
        size='M', W=45.0, LB=42.0, NH=8.7, FD=8.8, BD=2.0, RIB=1.5, collar='rib',
        SH=(45.0 / 2 - 3.4, 3.9), AP=(45.0 / 2, 20.0),
        sleeve=dict(kind='short', th=20.0, sl=14.0, ho=13.2),
        hem=dict(kind='hem', h=1.6, sag=0.45, out=0.2, twin=False),
        gap=0.22),
    'lekbong': dict(
        size='L', W=52.0, LB=74.0, NH=10.4, FD=13.8, BD=3.2, RIB=1.2, collar='binding',
        strap=5.0, AP=(26.0, 29.5),
        sleeve=None,
        hem=dict(kind='hem', h=2.2, sag=0.65, out=0.5, twin=True),
        gap=0.24),
    # long sleeves lie down along the body: the shoulder cap curves out to `cap`, then the
    # sleeve runs down at th degrees to the cuff (`len` from the shoulder point); its
    # inner edge comes up from the cuff and, above J where it crosses the side seam, lies
    # on the body as a fold up to F
    'lengan': dict(
        size='L', W=52.0, LB=72.0, NH=9.2, FD=9.5, BD=2.2, RIB=2.1, collar='rib',
        SH=(52.0 / 2 - 3, 4.6), AP=(52.0 / 2, 24.5),
        sleeve=dict(kind='long', cap=(37.0, 17.5), th=83.5, len=61.0, cuff_w=9.6, rib=4.5, pinch=0.0, F=(22.4, 16.0)),
        hem=dict(kind='hem', h=2.2, sag=0.5, out=0.5, twin=True),
        gap=0.22),
    'crewneck': dict(
        size='L', W=58.0, LB=69.0, NH=9.4, FD=8.4, BD=2.4, RIB=2.6, collar='rib',
        SH=(58.0 / 2 - 2.4, 5.0), AP=(58.0 / 2, 26.5),
        sleeve=dict(kind='long', cap=(41.5, 19.0), th=83.5, len=60.0, cuff_w=10.6, rib=7.0, pinch=1.3, F=(25.0, 17.5)),
        hem=dict(kind='band', h=7.0, inset=2.2, sag=0.2),
        gap=0.5, fleece=True),
    # hooded: the hood lies flat above the neck, its face opening up (from the front one
    # sees the inside of its back through it; from the back, its centre seam), sewn to the
    # body along `seam` (cm below the shoulders at the middle: front, back). hood: its top
    # (cm above the shoulders), half width, where it meets the shoulder seam (cm out from
    # the neck), the face opening (half width, its top, its bottom `v` above the front
    # seam), the hemmed band round it; drawstrings out of two eyelets. A kangaroo pocket,
    # or a zip down the middle with a pocket each side.
    'hoodie': dict(
        size='L', W=58.0, LB=70.0, NH=9.6, FD=9.0, BD=2.6, RIB=0.0, collar='hood',
        SH=(58.0 / 2 - 2.4, 5.0), AP=(58.0 / 2, 27.0),
        sleeve=dict(kind='long', cap=(41.5, 19.5), th=83.5, len=61.0, cuff_w=10.6, rib=7.0, pinch=1.3, F=(25.0, 18.0)),
        hem=dict(kind='band', h=7.0, inset=2.2, sag=0.2),
        hood=dict(top=27.0, half=17.5, base=3.6, tip=0.2, open_half=7.6, open_top=23.4, v=0.8, vc=(2.2, -3.5), band=3.0, eye=6.0),
        pocket=dict(kind='kangaroo', top=27.0, half_top=11.0, half=18.5, slant=10.0),
        cords=True, gap=0.5, fleece=True),
    'zipper': dict(
        size='L', W=58.0, LB=70.0, NH=9.6, FD=9.0, BD=2.6, RIB=0.0, collar='hood',
        SH=(58.0 / 2 - 2.4, 5.0), AP=(58.0 / 2, 27.0),
        sleeve=dict(kind='long', cap=(41.5, 19.5), th=83.5, len=61.0, cuff_w=10.6, rib=7.0, pinch=1.3, F=(25.0, 18.0)),
        hem=dict(kind='band', h=7.0, inset=2.2, sag=0.2),
        hood=dict(top=27.0, half=17.5, base=3.6, tip=0.2, open_half=7.6, open_top=23.4, v=0.3, vc=(3.4, -1.4), band=3.0, eye=6.0),
        pocket=dict(kind='split', top=27.0, half_top=11.0, half=18.5, slant=10.0, inner=2.3),
        zipper=dict(half=1.3), cords=True, gap=0.5, fleece=True),
}
if A.garment not in SPECS:
    sys.exit(f'unknown garment {A.garment}: {", ".join(SPECS)}')
G = SPECS[A.garment]
W, LB = G['W'], G['LB']
NH, FD, BD, RIB = G['NH'], G['FD'], G['BD'], G['RIB']
GAP = G['gap']
HEM = G['hem']
BAND = HEM['kind'] == 'band'  # a rib waistband, narrower than the body
HEM_X = W / 2 - HEM['inset'] if BAND else W / 2 + HEM.get('out', 0.5)
FLEECE = G.get('fleece', False)
SLEEVE = G['sleeve']
TOP_FRONT = A.side == 'depan'
AP_ = np.array(G['AP'], float)


def quad(p0, c, p1, n=64):
    t = np.linspace(0, 1, n)[:, None]
    return (1 - t) ** 2 * np.asarray(p0, float) + 2 * (1 - t) * t * np.asarray(c, float) + t ** 2 * np.asarray(p1, float)


def cubic(p0, c0, c1, p1, n=96):
    t = np.linspace(0, 1, n)[:, None]
    P = [np.asarray(q, float) for q in (p0, c0, c1, p1)]
    return (1 - t) ** 3 * P[0] + 3 * (1 - t) ** 2 * t * P[1] + 3 * (1 - t) * t ** 2 * P[2] + t ** 3 * P[3]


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
    return LB + HEM['sag'] * (1 - (np.asarray(x) / HEM_X) ** 2)


def side_seam(n=160):
    """the right side seam from the armpit down to the hem (a waistband: in to it)"""
    if not BAND:
        return quad(AP_, [W / 2 + 0.25, (AP_[1] + LB) / 2], [HEM_X, LB], n)
    yb = LB - HEM['h']
    return np.concatenate([
        quad(AP_, [W / 2 + 0.25, (AP_[1] + yb) / 2], [W / 2, yb - 1.4], n)[:-1],
        cubic([W / 2, yb - 1.4], [W / 2, yb - 0.4], [HEM_X + 0.15, yb - 0.3], [HEM_X, yb + 0.7], 40)[:-1],
        quad([HEM_X, yb + 0.7], [HEM_X + 0.05, (yb + LB) / 2], [HEM_X, LB], 40),
    ])


# the sleeves, the shoulders and the armholes
if SLEEVE and SLEEVE['kind'] == 'short':
    SH = np.array(G['SH'], float)
    TH = math.radians(SLEEVE['th'])
    SL, HO = SLEEVE['sl'], SLEEVE['ho']
    TE = SH + SL * np.array([math.cos(TH), math.sin(TH)])  # sleeve top end
    HE = TE + HO * np.array([-math.sin(TH), math.cos(TH)])  # sleeve hem end
    ARMHOLE = quad(SH, [SH[0] - 1.6, (SH[1] + AP_[1]) / 2 - 1.0], AP_, 200)  # the set-in sleeve's seam
    XMAX = TE[0]
elif SLEEVE and SLEEVE['kind'] == 'long':
    SH = np.array(G['SH'], float)
    TH = math.radians(SLEEVE['th'])
    D_ = np.array([math.cos(TH), math.sin(TH)])  # down the sleeve
    N_ = np.array([-math.sin(TH), math.cos(TH)])  # across it, inwards
    CAPP = np.array(SLEEVE['cap'], float)
    CAP = cubic(SH, SH + 4.5 * np.array([math.cos(0.33), math.sin(0.33)]), CAPP - 5.5 * D_, CAPP, 160)
    CAP_LEN = float(np.linalg.norm(np.diff(CAP, axis=0), axis=1).sum())
    TE = CAPP + (SLEEVE['len'] - CAP_LEN) * D_  # the cuff's outer end
    HE = TE + SLEEVE['cuff_w'] * N_  # its inner end
    FP = np.array(SLEEVE['F'], float)
    ARMHOLE = quad(SH, [SH[0] - 1.6, (SH[1] + AP_[1]) / 2 - 1.0], AP_, 200)
    XMAX = max(float(CAP[:, 0].max()), TE[0])
else:
    # a tank top: a strap over the shoulder, then the armhole down to the side seam
    SE = np.array([NH + G['strap'], 0.55])  # the strap's outer end at the shoulder seam
    ARMHOLE = cubic(SE, [SE[0] + 0.3, 11.0], [SE[0] + 1.2, AP_[1] - 1.5], AP_, 240)
    XMAX = HEM_X
if SLEEVE and SLEEVE['kind'] == 'long':
    # the sleeve's inner edge: from the cuff up to F; J where it crosses the side seam
    _inner = quad(HE, (HE + FP) / 2 + 0.5 * N_, FP, 400)
    _side = side_seam(400)
    _sx = np.interp(_inner[:, 1], _side[:, 1], _side[:, 0], left=np.nan, right=np.nan)
    _j = int(np.nonzero(_inner[:, 0] <= _sx)[0][0])
    J = _inner[_j]
    INNER = _inner[:_j + 1]  # cuff -> J: the outline
    FOLD = _inner[_j:][::-1]  # F -> J: lying on the body
    # a thick cuff is narrower than the sleeve: the sleeve is gathered into it
    PIN = SLEEVE.get('pinch', 0.0)
HOOD = G.get('hood')
POCKET = G.get('pocket')
ZIP = G.get('zipper')
if HOOD:
    _shc = quad([NH, 0], [(NH + SH[0]) / 2, SH[1] * 0.42], SH, 801)  # the shoulder seam
    _k = int(np.searchsorted(_shc[:, 0], NH + HOOD['base']))
    HB = _shc[_k]  # where the hood's outline meets the shoulder seam
    SHOULDER_REST = _shc[_k:]  # from there out to the shoulder point
    HT = HOOD['top']
    TIP = np.array([HOOD['tip'], -HT])  # the top, just right of the middle
    _hw = np.array([HOOD['half'], -HT * 0.39])  # its widest
    HOOD_OUT = np.concatenate([  # its outline, right half: the top -> the widest -> HB
        cubic(TIP, TIP + [HOOD['half'] * 0.55, 0], _hw + [0, -HT * 0.33], _hw, 160)[:-1],
        cubic(_hw, _hw + [0, HT * 0.2], HB + [1.6, -3.6], HB, 120)])
    VB = np.array([0.0, FD - HOOD['v']])  # the bottom of the face opening
    _ot = np.array([HOOD['tip'], -HOOD['open_top']])
    _ow = np.array([HOOD['open_half'], -HT * 0.31])
    FACE = np.concatenate([  # the face opening's edge, right half: its top -> the widest -> VB
        cubic(_ot, _ot + [5.0, 0.3], _ow + [0, -7.0], _ow, 160)[:-1],
        cubic(_ow, _ow + [0, 6.5], VB + np.array(HOOD['vc']), VB, 160)])
    SLIT = np.array([_ot, TIP])  # up from the opening's top: the band's two ends meet there
    _fi = len(FACE) // 2 + int(np.argmin(np.abs(FACE[len(FACE) // 2:, 1] - (FD - HOOD['eye']))))
    _t = FACE[_fi + 1] - FACE[_fi - 1]
    _n = np.array([-_t[1], _t[0]]) / np.linalg.norm(_t)
    EYE = FACE[_fi] + (_n if _n[0] > 0 else -_n) * HOOD['band'] * 0.5  # the right eyelet

    def hood_seam(front, n=161):
        """where the hood is sewn to the body: from HB on the left through the middle (y = FD
        or BD) to HB on the right"""
        c = np.array([0.0, FD if front else BD])
        r = cubic(HB, HB + [-1.5, 4.5 if front else 1.4], c + [6.0, 0], c, n)  # HB -> the middle
        return np.concatenate([r * [-1, 1], r[::-1][1:]])

    def seam_y(front, x):
        """the hood's seam, or the shoulder seam beyond HB: below it the body"""
        s = hood_seam(front, 401)
        s = s[s[:, 0] >= 0]
        ax = np.abs(np.asarray(x, float))
        return np.where(ax <= HB[0], np.interp(ax, s[:, 0], s[:, 1]), np.interp(ax, _shc[:, 0], _shc[:, 1]))
if POCKET:
    _pb = LB - HEM['h']  # sewn into the waistband's seam
    _pt = LB - POCKET['top']
    _a, _b = POCKET['half_top'], POCKET['half']
    _ps = _pt + POCKET['slant']
    _pi = POCKET.get('inner', 0.0)
    if POCKET['kind'] == 'kangaroo':  # one pocket: [(polyline, open)] round it
        POCKETS = [[(np.array([[-_a, _pt], [_a, _pt]]), False), (np.array([[_a, _pt], [_b, _ps]]), True),
                    (np.array([[_b, _ps], [_b, _pb]]), False), (np.array([[_b, _pb], [-_b, _pb]]), False),
                    (np.array([[-_b, _pb], [-_b, _ps]]), False), (np.array([[-_b, _ps], [-_a, _pt]]), True)]]
    else:  # one each side of the zip
        POCKETS = []
        for sx in (1, -1):
            P = [(np.array([[_pi, _pt], [_a, _pt]]), False), (np.array([[_a, _pt], [_b, _ps]]), True),
                 (np.array([[_b, _ps], [_b, _pb]]), False), (np.array([[_b, _pb], [_pi, _pb]]), False),
                 (np.array([[_pi, _pb], [_pi, _pt]]), False)]
            POCKETS.append([(p * [sx, 1], o) for p, o in P])
FRAME_Y_TOP = -(HOOD['top'] + 4.0) if HOOD else -6.0
FRAME_Y_BOT = LB + 6.0
FRAME = max(2 * (XMAX + 4.5), FRAME_Y_BOT - FRAME_Y_TOP)
FRAME_X0 = -FRAME / 2
FRAME_Y0 = (FRAME_Y_TOP + FRAME_Y_BOT) / 2 - FRAME / 2


# ---------------------------------------------------------------- soft folds (cm)
# Each fold: a ridge along a curve (p0, control, p1) with its height h (cm), width s (cm)
# and a lean (one side steeper). Those of the T-shirt (kaos3d.py), moved onto this
# garment: the body ones by its width and length, the sleeve ones along its sleeve.
TEE_W, TEE_LB = 52.0, 72.0
TEE_FOLDS = {
    True: [
        ((-22.0, 27.0), (-15.0, 33.0), (-7.0, 45.0), 0.50, 1.10, 0.35),
        ((21.0, 29.0), (15.0, 35.0), (9.0, 44.0), 0.45, 1.00, -0.30),
        ((-21.0, 59.0), (-3.0, 55.0), (15.0, 58.5), 0.35, 2.20, 0.20),
        ((6.0, 66.0), (13.0, 63.0), (22.0, 62.5), 0.28, 1.10, -0.30),
        ((-15.0, 69.0), (-9.0, 67.5), (-2.0, 69.5), 0.20, 0.90, 0.00),
        ((-24.0, 44.0), (-20.0, 50.0), (-17.0, 56.0), 0.30, 1.00, 0.25),
        ((24.0, 50.0), (20.0, 52.0), (15.0, 55.0), 0.24, 0.90, -0.25),
        ((-12.0, 13.5), (0.0, 12.0), (10.0, 14.0), 0.14, 1.40, 0.00),
        ((-20.0, 8.0), (-16.0, 10.0), (-12.0, 14.0), 0.18, 0.80, 0.30),
    ],
    False: [
        ((22.0, 27.0), (15.0, 34.0), (8.0, 45.0), 0.48, 1.15, -0.35),
        ((-21.0, 30.0), (-16.0, 36.0), (-11.0, 43.0), 0.42, 0.95, 0.30),
        ((-16.0, 58.0), (1.0, 54.5), (19.0, 59.0), 0.35, 2.30, -0.20),
        ((-22.0, 63.5), (-14.0, 64.0), (-6.0, 67.0), 0.26, 1.10, 0.30),
        ((23.0, 45.0), (19.0, 51.0), (16.0, 57.0), 0.28, 1.00, -0.25),
        ((-10.0, 9.0), (0.0, 8.0), (11.0, 9.5), 0.14, 1.50, 0.00),
    ],
}
# the sleeve folds of the T-shirt, in its sleeve's frame: (along the top line from the
# shoulder point, across towards the hem), cm
TEE_SLEEVE_FOLDS = {
    True: [((-1, (4.0, 7.5), (8.5, 7.8), (14.0, 9.0), 0.40, 0.80, 0.30)),
           ((1, (5.0, 10.0), (9.0, 10.5), (13.5, 11.5), 0.35, 0.70, -0.30)),
           ((1, (6.5, 2.5), (10.5, 2.6), (15.5, 3.4), 0.22, 0.70, 0.20))],
    False: [((1, (4.0, 7.5), (8.5, 7.8), (14.0, 9.0), 0.38, 0.80, -0.30)),
            ((-1, (5.0, 10.0), (9.0, 10.5), (13.5, 11.5), 0.34, 0.70, 0.30)),
            ((-1, (6.5, 2.5), (10.5, 2.6), (15.5, 3.4), 0.20, 0.70, -0.20))],
}


# long sleeves: (side, (s, t) x3, height, width, lean); see garment_folds
LONG_SLEEVE_FOLDS = {
    True: [(1, (0.04, 0.70), (0.22, 0.58), (0.40, 0.50), 0.42, 1.10, 0.30),
           (1, (0.42, 0.10), (0.48, 0.46), (0.54, 0.86), 0.30, 0.80, -0.25),
           (1, (0.62, 0.14), (0.66, 0.50), (0.70, 0.84), 0.24, 0.70, 0.20),
           (1, (0.79, 0.20), (0.81, 0.50), (0.84, 0.80), 0.18, 0.55, 0.00),
           (-1, (0.06, 0.66), (0.26, 0.56), (0.44, 0.52), 0.38, 1.05, 0.25),
           (-1, (0.47, 0.12), (0.52, 0.48), (0.57, 0.88), 0.28, 0.80, 0.25),
           (-1, (0.70, 0.16), (0.73, 0.50), (0.76, 0.82), 0.22, 0.65, -0.20)],
    False: [(1, (0.05, 0.68), (0.25, 0.57), (0.43, 0.50), 0.40, 1.10, -0.30),
            (1, (0.45, 0.12), (0.50, 0.47), (0.55, 0.86), 0.28, 0.80, 0.25),
            (1, (0.72, 0.16), (0.75, 0.50), (0.78, 0.82), 0.20, 0.60, 0.00),
            (-1, (0.04, 0.70), (0.21, 0.58), (0.38, 0.50), 0.40, 1.05, 0.30),
            (-1, (0.43, 0.10), (0.49, 0.46), (0.55, 0.86), 0.30, 0.80, -0.25),
            (-1, (0.64, 0.14), (0.68, 0.50), (0.71, 0.84), 0.22, 0.70, 0.20)],
}


def garment_folds(front):
    sx, sy = W / TEE_W, LB / TEE_LB
    # a short body has fewer, lower folds
    amp = min(1.0, 0.55 + 0.45 * LB / TEE_LB)
    out = []
    for p0, c, p1, h, s, lean in TEE_FOLDS[front]:
        f = lambda p: (p[0] * sx, p[1] * sy)
        out.append((f(p0), f(c), f(p1), h * amp, s * min(1.0, sy * 1.2), lean))
    if SLEEVE and SLEEVE['kind'] == 'short':
        d = np.array([math.cos(TH), math.sin(TH)])
        n = np.array([-math.sin(TH), math.cos(TH)])
        k = SL / 19.0
        for sx_, *rest in TEE_SLEEVE_FOLDS[front]:
            pts = [rest[0], rest[1], rest[2]]
            q = []
            for a_, b_ in pts:
                p = SH + a_ * k * d + b_ * (HO / 16.2) * n
                q.append((sx_ * p[0], p[1]))
            out.append((q[0], q[1], q[2], rest[3], rest[4] * min(1, k), rest[5] * sx_))
    if SLEEVE and SLEEVE['kind'] == 'long':
        # in the sleeve's frame: s down it (0 at the cap's end .. 1 at the cuff), t across
        # it (0 at the outer edge .. 1 at the inner one)
        inner = np.concatenate([FOLD, INNER[::-1][1:]])  # F -> J -> the cuff
        arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(inner, axis=0), axis=1))])

        def at(sx_, s_, t_):
            o = CAPP + s_ * (TE - CAPP)
            k_ = np.interp(s_ * arc[-1], arc, np.arange(len(inner)))
            i0 = int(min(k_, len(inner) - 2))
            q = inner[i0] + (k_ - i0) * (inner[i0 + 1] - inner[i0])
            p = (1 - t_) * o + t_ * q
            return (sx_ * p[0], p[1])
        for sx_, a, b, c, h, w, lean in LONG_SLEEVE_FOLDS[front]:
            out.append((at(sx_, *a), at(sx_, *b), at(sx_, *c), h, w, lean * sx_))
    if HOOD:  # on the hood: its sides beside the band (front), its back (back)
        if front:
            out += [((11.5, -19.0), (14.6, -10.0), (12.8, -1.0), 0.32, 1.3, 0.2),
                    ((-11.0, -20.0), (-14.3, -11.5), (-12.6, -2.5), 0.30, 1.2, -0.2),
                    ((9.0, -1.5), (11.0, 1.0), (13.5, 2.5), 0.18, 0.8, 0.0)]
        else:
            out += [((-6.0, -22.0), (-8.5, -12.0), (-6.5, -2.0), 0.30, 1.6, 0.25),
                    ((7.5, -19.0), (10.5, -10.0), (9.0, -1.0), 0.28, 1.4, -0.2),
                    ((-3.0, -6.0), (0.0, -4.5), (3.5, -6.5), 0.16, 1.0, 0.0)]
    if FLEECE:  # thick cloth: broader, softer folds
        out = [(a, b, c, h * 1.2, w * 1.5, lean) for a, b, c, h, w, lean in out]
    return out


def fold_field(u, v, front, outline):
    """the folds' height (cm) at pattern points (u, v); 0 at the outline"""
    from scipy.spatial import cKDTree
    pts = np.stack([u, v], 1)
    z = np.zeros(len(u))
    for p0, c, p1, h, s, lean in garment_folds(front):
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
    # a broad, low undulation everywhere (never below the flat layer)
    r = np.random.default_rng(11 if front else 12)
    for _ in range(3):
        a = r.uniform(0, math.pi)
        lam = r.uniform(16, 28)
        z += 0.045 * (1 + np.sin(2 * math.pi * (u * math.cos(a) + v * math.sin(a)) / lam + r.uniform(0, 6.3)))
    dist = cKDTree(outline).query(pts)[0]
    fade = np.clip((dist - 0.4) / 3.0, 0, 1)
    if BAND:  # the rib waistband lies flat
        z *= np.clip((LB - HEM['h'] - 0.3 - v) / 1.5, 0, 1)
    return z * fade * fade * (3 - 2 * fade)


def smooth(e0, e1, x):
    t = np.clip((np.asarray(x, float) - e0) / (e1 - e0), 0, 1)
    return t * t * (3 - 2 * t)


def lift_field(u, v):
    """long sleeves: the sleeve lying on the body near the armpit (between its fold and the
    body's edge under it) is two layers higher than the body (cm)"""
    z = np.zeros(len(u))
    if not (SLEEVE and SLEEVE['kind'] == 'long'):
        return z
    from scipy.spatial import cKDTree
    fold = resample(FOLD, 0.05)
    tan = np.gradient(fold, axis=0)
    tan /= np.linalg.norm(tan, axis=1)[:, None]
    nout = np.stack([tan[:, 1], -tan[:, 0]], 1)  # towards the sleeve
    arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(fold, axis=0), axis=1))])
    side = side_seam(400)
    tree = cKDTree(fold)
    for sx in (1, -1):
        sel = (v > FP[1] - 4) & (v < J[1] + 2) & (u * sx > FP[0] - 4)
        q = np.stack([u[sel] * sx, v[sel]], 1)
        d, i = tree.query(q)
        sgn = ((q - fold[i]) * nout[i]).sum(1)
        edge = np.where(q[:, 1] < AP_[1], np.interp(q[:, 1], ARMHOLE[:, 1], ARMHOLE[:, 0]), np.interp(q[:, 1], side[:, 1], side[:, 0]))
        z[sel] = 2.3 * GAP * smooth(0, 0.45, sgn) * smooth(-1.2, 0.8, edge - q[:, 0]) * smooth(0, 2.5, arc[i])
    return z


def face_edge(step=0.05):
    """the face opening's edge, both halves, and the slit up from its top"""
    r = np.concatenate([resample(FACE, step), resample(SLIT, step)])
    return np.concatenate([r, r * [-1, 1]])


def hood_field(u, v, front, rim):
    """the top layer's own height on a hooded garment (cm): the hood a little puffier than
    the body (it is two layers), the hemmed band round the face opening (a drawstring runs
    inside it), the zip"""
    from scipy.spatial import cKDTree
    z = np.zeros(len(u))
    if not HOOD:
        return z
    pts = np.stack([u, v], 1)
    above = seam_y(front, u) - v  # > 0 on the hood
    # the hood is a bag: flattened, it still stands up most round its face opening
    out_ = np.concatenate([HOOD_OUT, HOOD_OUT * [-1, 1]])
    d_out = cKDTree(out_).query(pts)[0]
    fade = smooth(0.3, 2.2, cKDTree(rim).query(pts)[0])
    puff = 0.25 + (0.75 if front else 0.35) * smooth(1.0, 7.0, d_out)
    z += puff * smooth(-0.6, 1.6, above) * np.maximum(fade, smooth(0.2, 3.0, d_out) * (1 if front else 0))
    if front:
        d = cKDTree(face_edge()).query(pts)[0]
        bw = HOOD['band']
        band = (0.10 + 0.30 * np.sin(np.pi * np.clip(d / bw, 0, 1)) ** 0.6) * (d < bw)
        z += band * smooth(-0.5, 0.3, above)
        if ZIP:
            zz = (np.abs(u) < ZIP['half'] + 0.3) & (v > VB[1])
            au = np.abs(u[zz])
            z[zz] += 0.08 * (1 - smooth(ZIP['half'], ZIP['half'] + 0.3, au)) + 0.10 * (1 - smooth(0.3, 0.45, au))
    return z


# ---------------------------------------------------------------- the pattern
def right_half(h):
    """the outline from the end of the neck opening at the shoulder round to the middle
    of the hem, right half: [(points, joined)]"""
    opening_c = neck(True, RIB)[-1]
    start = resample([opening_c, [NH, 0.0]], h * 0.5)[:-1]
    if SLEEVE and SLEEVE['kind'] == 'short':
        top = np.concatenate([
            start,
            resample(quad([NH, 0], [(NH + SH[0]) / 2, SH[1] * 0.42], SH), h * 0.6)[:-1],
            resample(quad(SH, [(SH[0] + TE[0]) / 2 + 0.2, (SH[1] + TE[1]) / 2 - 0.35], TE), h * 0.6),
        ])
        cuff = resample([TE, HE], h * 0.6)[1:-1]
        side = np.concatenate([
            resample(quad(HE, [AP_[0] + 2.4, AP_[1] + 1.2], AP_), h * 0.6)[:-1],
            resample(quad(AP_, [W / 2 + 0.25, (AP_[1] + LB) / 2], [HEM_X, LB]), h * 0.6),
        ])
        return [(top, True), (cuff, False), (side, True)]
    if SLEEVE and SLEEVE['kind'] == 'long':
        rib = SLEEVE['rib']
        if PIN > 0:  # a thick cuff, narrower than the sleeve
            Ro, Ri = TE - rib * D_, HE - rib * D_
            k = int(np.nonzero(((INNER - HE) @ -D_) >= rib + 1.4)[0][0])
            outer = np.concatenate([
                resample([CAPP, Ro - 1.4 * D_], h * 0.6)[:-1],
                resample(cubic(Ro - 1.4 * D_, Ro - 0.5 * D_, Ro + PIN * N_ - 0.5 * D_, Ro + PIN * N_ + 0.2 * D_, 40), h * 0.3)[:-1],
                resample([Ro + PIN * N_ + 0.2 * D_, TE + PIN * N_], h * 0.6)])
            inner = np.concatenate([
                resample([HE - PIN * N_, Ri - PIN * N_ + 0.2 * D_], h * 0.6)[:-1],
                resample(cubic(Ri - PIN * N_ + 0.2 * D_, Ri - PIN * N_ - 0.5 * D_, Ri - 0.5 * D_, INNER[k], 40), h * 0.3)[:-1],
                resample(INNER[k:], h * 0.6)])
            te, he = TE + PIN * N_, HE - PIN * N_
        else:
            outer = resample([CAPP, TE], h * 0.6)
            inner = resample(INNER, h * 0.6)
            te, he = TE, HE
        if HOOD:  # round the hood from its top, then the rest of the shoulder
            head = np.concatenate([resample(HOOD_OUT, h * 0.6)[:-1], resample(SHOULDER_REST, h * 0.6)[:-1]])
        else:
            head = np.concatenate([start, resample(quad([NH, 0], [(NH + SH[0]) / 2, SH[1] * 0.42], SH), h * 0.6)[:-1]])
        top = np.concatenate([head, resample(CAP, h * 0.6)[:-1], outer])
        cuff = resample([te, he], h * 0.6)[1:-1]
        sd = side_seam(400)
        sd = np.concatenate([[J], sd[sd[:, 1] > J[1] + 0.05]])
        side = np.concatenate([inner[:-1], resample(sd, h * 0.6)])
        return [(top, True), (cuff, False), (side, True)]
    # tank top: strap, armhole (open, bound), side
    top = np.concatenate([start, resample(quad([NH, 0], [(NH + SE[0]) / 2, 0.2], SE), h * 0.5)])
    arm = resample(ARMHOLE, h * 0.5)[1:-1]
    side = resample(quad(AP_, [W / 2 + 0.25, (AP_[1] + LB) / 2], [HEM_X, LB]), h * 0.6)
    return [(top, True), (arm, False), (side, True)]


def opening_of(front, h):
    """the panel's open edge at the top, from left to right: the neck opening; with a hood,
    the face opening (front: from the top down round it and back up) or nothing but the
    hood's top (back)"""
    if not HOOD:
        return resample(neck(front, RIB), h * 0.5)
    if not front:
        return np.array([TIP * [-1, 1], TIP])
    right = np.concatenate([resample(FACE[::-1], h * 0.5)[:-1], resample(SLIT, h * 0.5)])  # VB -> the opening's top -> TIP
    left = mirror(right)  # the top -> VB
    return np.concatenate([left[:-1], right])


def seam_of(front):
    """the line where the collar (or the hood) is sewn to the body"""
    return hood_seam(front) if HOOD else neck(front, 0.0)


def zip_chains():
    """the zip's two edges: kept as edges of the front panel (a clean edge to the print)"""
    if not ZIP:
        return []
    y = np.arange(VB[1] + 1.0, LB - 0.4, 0.5)
    return [np.stack([np.full(len(y), sx * ZIP['half']), y], 1) for sx in (-1, 1)]


def build_pattern(h):
    rh = right_half(h)
    hem = resample(quad([HEM_X, LB], [0, LB + 2 * HEM['sag']], [-HEM_X, LB]), h * 0.6)[1:-1]

    def panel(front):
        opening = opening_of(front, h)
        seam = resample(seam_of(front), h * 0.5)
        pieces = [(opening, False)]
        for k, (p, j) in enumerate(rh):
            pieces.append((p[1:] if k == 0 else p, j))
        pieces.append((hem, False))
        for k, (p, j) in enumerate(reversed(rh)):
            q = mirror(p)
            pieces.append((q[:-1] if k == len(rh) - 1 else q, j))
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
        import bpy  # noqa: F401 (it brings mathutils)
        from mathutils import Vector
        from mathutils.geometry import delaunay_2d_cdt
        pieces, seam = panel(front)
        bnd = np.concatenate([p for p, _ in pieces])
        joined = np.concatenate([np.full(len(p), j) for p, j in pieces])
        xs = np.arange(FRAME_X0, FRAME_X0 + FRAME, h)
        ys = np.arange(FRAME_Y0, FRAME_Y0 + FRAME, h * math.sqrt(3) / 2)
        gx, gy = np.meshgrid(xs, ys)
        gx = gx + (np.arange(len(ys))[:, None] % 2) * h / 2
        lat = np.stack([gx.ravel(), gy.ravel()], 1) + rng.uniform(-0.1, 0.1, (gx.size, 2)) * h
        lat = lat[inside(lat, bnd)]
        seam_in = seam[1:-1]
        chains, extra = [], np.zeros((0, 2))
        if SLEEVE and SLEEVE['kind'] == 'long':
            # the sleeves' folds on the body: kept as edges (a crisp step), with rows of
            # points beside them; they stop short of J, which is on the outline
            f = resample(FOLD, 0.05)
            arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(f, axis=0), axis=1))])
            f = resample(f[arc < arc[-1] - 0.4], h * 0.5)
            tn = np.gradient(f, axis=0)
            tn /= np.linalg.norm(tn, axis=1)[:, None]
            nout = np.stack([tn[:, 1], -tn[:, 0]], 1)
            rows = np.concatenate([f[1:-1] + nout[1:-1] * o for o in (0.25, 0.55, -0.25)])
            for sx in (1, -1):
                chains.append(f * [sx, 1])
                extra = np.concatenate([extra, rows * [sx, 1]])
        if front:  # the zip's edges, with a row of points each side
            for c in zip_chains():
                c = resample(c, h * 0.5)
                chains.append(c)
                extra = np.concatenate([extra, c[1:-1] + [0.3, 0], c[1:-1] - [0.3, 0]])
        sa = np.concatenate([bnd, seam[:-1]] + [c[:-1] for c in chains])
        sb = np.concatenate([np.roll(bnd, -1, 0), seam[1:]] + [c[1:] for c in chains])
        if len(extra):
            extra = extra[inside(extra, bnd) & (seg_dist(extra, sa, sb) > 0.15 * h)]
        # a row of points along the outline, a third of the spacing in (kaos3d.py: even
        # triangles where the cloth rolls over the seams)
        tan = np.roll(bnd, -1, 0) - np.roll(bnd, 1, 0)
        tan /= np.linalg.norm(tan, axis=1)[:, None]
        nrm = np.stack([-tan[:, 1], tan[:, 0]], 1)
        area = np.sum(bnd[:, 0] * np.roll(bnd[:, 1], -1) - np.roll(bnd[:, 0], -1) * bnd[:, 1])
        if area < 0:
            nrm = -nrm
        row = bnd + nrm * 0.3 * h
        row = row[inside(row, bnd) & (seg_dist(row, sa, sb) > 0.25 * h)]
        keep = []
        for q in row:
            if all(np.hypot(*(q - k)) > 0.3 * h for k in keep[-6:]):
                keep.append(q)
        row = np.array(keep)
        lat = lat[seg_dist(lat, sa, sb) > 0.7 * h]
        if len(extra):  # and away from the rows beside the folds
            from scipy.spatial import cKDTree
            lat = lat[cKDTree(extra).query(lat)[0] > 0.45 * h]
        verts = np.concatenate([bnd, seam_in] + chains + [extra, row, lat])
        nb = len(bnd)
        edges = [(i, (i + 1) % nb) for i in range(nb)]
        o = nb
        for c in [seam_in] + chains:
            edges += [(o + i, o + i + 1) for i in range(len(c) - 1)]
            o += len(c)
        r = delaunay_2d_cdt([Vector(v) for v in verts], edges, [list(range(nb))], 1, 1e-6, True)
        out_v = np.array([[v.x, v.y] for v in r[0]])
        assert len(out_v) == len(verts) and np.allclose(out_v, verts), 'the triangulation moved points'
        kind = np.concatenate([np.where(joined, 1, 0), np.full(len(verts) - nb, 2)])
        return verts, np.array(r[2]), kind, nb

    return triangulate, panel


def rib_test(front, p):
    """inside the collar rib or binding (between the opening and the seam)?"""
    if HOOD:
        return np.zeros(np.shape(p)[:-1], bool)
    d = FD if front else BD
    x, y = p[..., 0], p[..., 1]
    a = np.arccos(np.clip(-x / NH, -1, 1))
    ys = d * np.sin(a) ** (0.85 if front else 1.4)
    return (np.abs(x) < NH) & (y < ys)


def binding_test(p):
    """a tank top's armholes: inside the binding along them?"""
    if SLEEVE:
        return np.zeros(p.shape[:-1], bool)
    from scipy.spatial import cKDTree
    pts = p.reshape(-1, 2)
    t = cKDTree(np.concatenate([ARMHOLE, mirror(ARMHOLE)]))
    d = t.query(pts)[0]
    return (d < G['RIB']).reshape(p.shape[:-1])


def band_test(p):
    """in a rib band: the cuffs of long sleeves, a waistband?"""
    p = np.asarray(p, float).reshape(-1, 2)
    out = np.zeros(len(p), bool)
    if BAND:
        out |= p[:, 1] > LB - HEM['h']
    if SLEEVE and SLEEVE['kind'] == 'long':
        for sx in (1, -1):
            q = p * [sx, 1]
            a = (q - TE) @ D_  # 0 at the cuff's edge, < 0 up the sleeve
            b = (q - TE) @ N_  # across it
            out |= (a > -SLEEVE['rib']) & (a < 1.0) & (b > -PIN - 1.0) & (b < SLEEVE['cuff_w'] + PIN + 1.0)
    return out


def hood_test(front, p):
    """on the hood (above its seam), or on the zip?"""
    p = np.asarray(p, float).reshape(-1, 2)
    out = np.zeros(len(p), bool)
    if HOOD:
        out |= p[:, 1] < seam_y(front, p[:, 0])
    if ZIP and front:
        out |= (np.abs(p[:, 0]) < ZIP['half']) & (p[:, 1] > VB[1])
    return out


ZB = 0.12
ZT = ZB + GAP
ZJ = (ZT + ZB) / 2


def round_edge(d):
    """0 at a joined seam (d, cm) up to 1 (flat) at 2.5 gaps in from it"""
    return np.sqrt(1 - (1 - np.clip(d / (2.5 * GAP), 0, 1)) ** 2)


# ---------------------------------------------------------------- detail (height, mm)
PXCM = 20
DX0, DY0, DSPAN = FRAME_X0, FRAME_Y0, FRAME


def gauss(d, w):
    return np.exp(-0.5 * (d / w) ** 2)


def stitches(along, dist, at, length=0.36):
    """a row of stitches: raised threads with the needle holes between them"""
    ph = (along / length) % 1.0
    thread = np.where(ph < 0.82, 1.0, -0.6)
    return thread * gauss(dist - at, 0.035)


def band_detail(t, d, outside, h, twin):
    """a folded hem of height h (cm) at distance d in from its edge, t along it"""
    v = 0.28 * np.clip((h - 0.05 - d) / 0.25, 0, 1) * (d > 0)
    v -= np.where((d < 0.35) & (d > 0), 0.25 * (1 - d / 0.35) ** 2, 0)
    if outside:
        if twin:
            v += 0.22 * (stitches(t, d, h * 0.7) + stitches(t + 0.17, d, h * 0.7 + 0.63))
        else:
            v += 0.22 * stitches(t, d, h - 0.45)
    return v


def detail_map(front, outside):
    """height (mm) over the pattern for one panel: the outside of the top layer or the
    inside of the bottom one (seen through the neck)"""
    from scipy.spatial import cKDTree
    n = int(DSPAN * PXCM)
    c = (np.arange(n) + 0.5) / PXCM
    x, y = np.meshgrid(DX0 + c, DY0 + c)
    hgt = np.zeros_like(x)
    if BAND:
        # a rib waistband: wales up and down, its seam, the body gathered into it
        yb = LB - HEM['h']
        z = (y > yb - 4.5) & (np.abs(x) < W / 2 + 1)
        yy, xx = y[z], x[z]
        db = hem_y(xx) - yy
        inb = (yy > yb) & (db > -0.5)
        v = np.where(inb, 0.2 * np.cos(2 * math.pi * xx / 0.24), 0)
        v -= np.where(inb & (db < 0.45) & (db > 0), 0.3 * (1 - db / 0.45) ** 2, 0)
        v -= 0.4 * gauss(yy - yb, 0.06)
        g = (yy < yb) & (yy > yb - 4.5)
        ph = 1.4 * np.sin(xx * 0.37) + 0.8 * np.sin(xx * 0.11 + 1.0)  # not quite even
        v += np.where(g, 0.38 * np.cos(2 * math.pi * xx / 1.3 + ph) * np.exp(-(yb - yy) / 1.2), 0)
        if ZIP and front:  # the zip runs down through it
            v *= smooth(ZIP['half'] + 0.1, ZIP['half'] + 0.4, np.abs(xx))
        hgt[z] += v
    else:
        # body hem
        dh = hem_y(x) - y
        body = np.abs(x) < HEM_X + 1
        band = body & (dh > -0.5) & (dh < HEM['h'] + 0.6)
        hgt[band] += band_detail(x[band], dh[band], outside, HEM['h'], HEM.get('twin', True))
    if SLEEVE and SLEEVE['kind'] == 'long':
        rib = SLEEVE['rib']
        for sx in (1, -1):
            px = x * sx
            a = (px - TE[0]) * D_[0] + (y - TE[1]) * D_[1]  # 0 at the cuff's edge, < 0 up the sleeve
            b = (px - TE[0]) * N_[0] + (y - TE[1]) * N_[1]  # across
            zone = (a > -rib - 3.5) & (a < 0.6) & (b > -PIN - 1.5) & (b < SLEEVE['cuff_w'] + PIN + 1.5)
            aa, bb = -a[zone], b[zone]  # from the cuff's edge up the sleeve
            cz = (aa < rib) & (aa > -0.5)
            v = np.where(cz, 0.2 * np.cos(2 * math.pi * bb / 0.24), 0)  # the rib's wales along the sleeve
            v -= np.where(cz & (aa < 0.4) & (aa > 0), 0.3 * (1 - aa / 0.4) ** 2, 0)  # its folded edge
            v -= 0.4 * gauss(aa - rib, 0.06)  # the seam to the sleeve
            if PIN > 0:  # the sleeve gathered into the cuff
                gz = (aa > rib) & (aa < rib + 3.5)
                v += np.where(gz, 0.3 * np.cos(2 * math.pi * bb / 1.15 + 0.7 * sx) * np.exp(-(aa - rib) / 1.0), 0)
            hgt[zone] += v
        if outside:
            # the armhole seam down to the fold (below it lies under the sleeve)
            arm = ARMHOLE[ARMHOLE[:, 1] <= FP[1] + 0.3]
            fold = resample(FOLD, 0.05)
            for sx in (1, -1):
                curve = arm * np.array([sx, 1])
                tree = cKDTree(curve)
                near = (np.abs(x - sx * curve[:, 0].mean()) < 5) & (y > SH[1] - 2) & (y < FP[1] + 1.5)
                dd, ii = tree.query(np.stack([x[near], y[near]], 1))
                tang = np.gradient(curve, axis=0)[ii]
                rel = np.stack([x[near], y[near]], 1) - curve[ii]
                side = np.sign(rel[:, 0] * tang[:, 1] - rel[:, 1] * tang[:, 0]) * sx
                fade = np.clip((FP[1] + 0.3 - y[near]) / 1.5, 0, 1)
                hgt[near] += (-0.35 * gauss(dd, 0.05) + 0.12 * np.clip(1 - dd / 0.7, 0, 1) * (side < 0)) * fade
                # the sleeve's fold lying on the body: a soft crease along it
                curve = fold * np.array([sx, 1])
                near = (np.abs(x - sx * curve[:, 0].mean()) < 6) & (y > FP[1] - 1) & (y < J[1] + 1)
                dd, ii = cKDTree(curve).query(np.stack([x[near], y[near]], 1))
                hgt[near] += -0.25 * gauss(dd, 0.09)
    elif SLEEVE and SLEEVE['kind'] == 'short':
        for sx in (1, -1):
            px = x * sx
            dl = (HE - TE) / np.linalg.norm(HE - TE)
            nin = -np.array([math.cos(TH), math.sin(TH)])
            t = (px - TE[0]) * dl[0] + (y - TE[1]) * dl[1]
            d = (px - TE[0]) * nin[0] + (y - TE[1]) * nin[1]
            b = (t > -0.5) & (t < HO + 0.5) & (d > -0.5) & (d < 3.0)
            hgt[b] += band_detail(t[b], d[b], outside, 2.55, True)
        if outside:
            for sx in (1, -1):
                curve = ARMHOLE * np.array([sx, 1])
                tree = cKDTree(curve)
                near = (np.abs(x - sx * (SH[0] + AP_[0]) / 2) < 6) & (y > SH[1] - 2) & (y < AP_[1] + 2)
                dd, ii = tree.query(np.stack([x[near], y[near]], 1))
                tang = np.gradient(curve, axis=0)[ii]
                rel = np.stack([x[near], y[near]], 1) - curve[ii]
                side = np.sign(rel[:, 0] * tang[:, 1] - rel[:, 1] * tang[:, 0]) * sx
                v = -0.35 * gauss(dd, 0.05) + 0.12 * np.clip(1 - dd / 0.7, 0, 1) * (side < 0)
                hgt[near] += v
    else:
        # the armhole bindings: a narrow folded band, stitched once near its inner edge
        bw = G['RIB']
        for sx in (1, -1):
            curve = ARMHOLE * np.array([sx, 1])
            tree = cKDTree(curve)
            arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(curve, axis=0), axis=1))])
            near = (np.abs(x - sx * (SE[0] + AP_[0]) / 2) < (AP_[0] - SE[0]) / 2 + 3) & (y > -1) & (y < AP_[1] + 2)
            dd, ii = tree.query(np.stack([x[near], y[near]], 1))
            al = arc[ii]
            v = np.zeros_like(dd)
            inb = dd < bw
            v += np.where(inb, 0.22 + 0.05 * np.cos(2 * math.pi * al / 0.2), 0)
            v -= np.where(inb & (dd < 0.3), 0.25 * (1 - dd / 0.3) ** 2, 0)
            v -= 0.35 * gauss(dd - bw, 0.05)
            if outside:
                v += 0.2 * stitches(al, dd, bw - 0.3)
            v[dd > bw + 0.5] = 0
            hgt[near] += v
    if HOOD:
        hgt += hood_detail(x, y, front, outside)
        return hgt
    # the collar: rib knit (or a binding) between the opening and the seam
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
        if G['collar'] == 'rib':
            v += np.where((s > RIB) & (s < RIB + 0.8), 0.14, 0)
            v += 0.2 * stitches(al, s, RIB + 0.22) + 0.2 * stitches(al + 0.17, s, RIB + 0.62)
        else:
            v += 0.2 * stitches(al, s, RIB - 0.3)
    elif not front:
        tape = (s > RIB - 0.15) & (s < RIB + 1.0)
        v += np.where(tape, 0.3 + 0.05 * np.cos(2 * math.pi * al / 0.07), 0)
        v += 0.2 * stitches(al, s, RIB + 0.9)
    v[dd > 0.5] = 0
    hgt[zone] += v
    return hgt


def seam_detail(x, y, curve, zone, below, twin=True):
    """a seam along a curve: its groove, the cloth puffed a little beside it and a row (or
    two) of stitches on the side `below` (+1: larger y)"""
    from scipy.spatial import cKDTree
    tree = cKDTree(curve)
    arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(curve, axis=0), axis=1))])
    dd, ii = tree.query(np.stack([x[zone], y[zone]], 1))
    tang = np.gradient(curve, axis=0)[ii]
    rel = np.stack([x[zone], y[zone]], 1) - curve[ii]
    side = np.sign(rel[:, 0] * tang[:, 1] - rel[:, 1] * tang[:, 0]) * np.sign(tang[:, 0] + 1e-9) * below
    al = arc[ii]
    v = -0.35 * gauss(dd, 0.06) + 0.12 * np.clip(1 - dd / 0.8, 0, 1) * (side > 0)
    sd = dd * (side > 0)
    v += 0.2 * stitches(al, sd, 0.3) * (side > 0)
    if twin:
        v += 0.2 * stitches(al + 0.17, sd, 0.7) * (side > 0)
    return v


def hood_detail(x, y, front, outside):
    """the hood's details (mm): the band round the face opening with its stitching and the
    eyelets, the seam to the body, the centre seam; the zip; the pockets"""
    from scipy.spatial import cKDTree
    hgt = np.zeros_like(x)
    bw = HOOD['band']
    near_hood = (np.abs(x) < HOOD['half'] + 2) & (y < max(FD, BD) + 3)
    if front and outside:
        # the band: folded at the edge, stitched near its inner side
        edge = face_edge(0.03)
        arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(edge, axis=0), axis=1))])
        zone = near_hood & (np.abs(x) < HOOD['open_half'] + bw + 1.5)
        dd, ii = cKDTree(edge).query(np.stack([x[zone], y[zone]], 1))
        al = arc[ii]
        above = seam_y(True, x[zone]) - y[zone]
        inb = (dd < bw) & (above > -0.2)
        v = np.where(inb & (dd < 0.4), -0.28 * (1 - dd / 0.4) ** 2, 0)
        v -= 0.18 * gauss(dd - bw, 0.07) * (above > 0)
        v += 0.22 * stitches(al, dd, bw - 0.45) * (above > 0.3)
        hgt[zone] += v
        # the seam to the body where the band does not cover it
        seam = resample(hood_seam(True), 0.03)
        zone = near_hood & (y > -2) & (y < FD + 3)
        db = cKDTree(edge).query(np.stack([x[zone], y[zone]], 1))[0]
        hgt[zone] += seam_detail(x, y, seam, zone, 1) * smooth(bw - 0.1, bw + 0.4, db)
        # eyelets: a metal ring round a hole
        for sx in (1, -1):
            r = np.hypot(x - sx * EYE[0], y - EYE[1])
            ring = (r < 0.62)
            hgt[ring] += np.where(r[ring] < 0.3, -1.4, 0.45 * np.sqrt(np.clip(np.sin(np.pi * (r[ring] - 0.3) / 0.32), 0, 1)))
    elif not front and outside:
        # the hood's centre seam, top-stitched both sides, down to its seam to the body
        cs = (np.abs(x) < 1.2) & (y > -HOOD['top'] - 1) & (y < BD + 0.3)
        xx, yy = x[cs], y[cs]
        v = -0.35 * gauss(xx, 0.06) + 0.1 * np.clip(1 - np.abs(xx) / 0.9, 0, 1)
        v += 0.2 * stitches(yy, np.abs(xx), 0.35) + 0.2 * stitches(yy + 0.17, np.abs(xx), 0.7) * (xx > 0)
        hgt[cs] += v
        seam = resample(hood_seam(False), 0.03)
        zone = near_hood & (y > -2) & (y < BD + 3)
        hgt[zone] += seam_detail(x, y, seam, zone, 1)
    elif not front:
        # inside the hood's back (seen through the face opening): the centre seam's
        # overlocked allowance lying to one side, the tape over the seam to the body
        cs = (x > -0.3) & (x < 1.2) & (y > -HOOD['top'] - 1) & (y < BD + 0.5)
        xx, yy = x[cs], y[cs]
        al = (xx > 0.05) & (xx < 0.95)
        v = -0.3 * gauss(xx, 0.05) + np.where(al, 0.32 + 0.06 * np.cos(2 * math.pi * yy / 0.12), 0)
        hgt[cs] += v
        seam = resample(hood_seam(False), 0.03)
        zone = near_hood & (y > -1) & (y < BD + 3)
        dd = cKDTree(seam).query(np.stack([x[zone], y[zone]], 1))[0]
        tape = dd < 0.9
        hgt[zone] += np.where(tape, 0.3 + 0.05 * np.cos(2 * math.pi * x[zone] / 0.07), 0) - 0.3 * gauss(dd - 0.9, 0.05)
    if ZIP and front and outside:
        zz = (np.abs(x) < ZIP['half'] + 0.8) & (y > VB[1] - 0.5) & (y < LB + 0.5)
        ax, yy = np.abs(x[zz]), y[zz]
        teeth = ax < 0.4
        v = np.where(teeth, 0.25 * np.clip(np.cos(2 * math.pi * yy / 0.3), 0, 1) ** 0.5 + 0.1, 0)
        tape = (ax >= 0.4) & (ax < ZIP['half'])
        v += np.where(tape, 0.04 * np.cos(2 * math.pi * yy / 0.08), 0)
        v += 0.2 * stitches(yy, ax, ZIP['half'] - 0.3)
        v -= 0.25 * gauss(ax - ZIP['half'], 0.05)  # where the cloth folds over the tape
        hgt[zz] += v
    if POCKET and front and outside:
        for pk in POCKETS:
            hgt += pocket_detail(x, y, pk)
    return hgt


def pocket_polygon(pk, step=0.05):
    return np.concatenate([resample(p, step)[:-1] for p, _ in pk])


def in_polygon(pts, poly):
    """even-odd test of points against a closed polygon"""
    out = np.zeros(len(pts), bool)
    x0, y0 = poly[:, 0], poly[:, 1]
    x1, y1 = np.roll(x0, -1), np.roll(y0, -1)
    for i in range(0, len(pts), 20000):
        x, y = pts[i:i + 20000, 0][:, None], pts[i:i + 20000, 1][:, None]
        c = ((y0 > y) != (y1 > y)) & (x < (x1 - x0) * (y - y0) / (y1 - y0 + 1e-12) + x0)
        out[i:i + 20000] = c.sum(1) % 2 == 1
    return out


def pocket_detail(x, y, pk):
    """a pocket's details (mm), inside its outline: stitched edges (two rows of stitches),
    the hemmed openings with a bar tack at each end"""
    from scipy.spatial import cKDTree
    poly = pocket_polygon(pk, 0.2)
    x0, y0 = poly.min(0) - 0.5
    x1, y1 = poly.max(0) + 0.5
    zone = (x > x0) & (x < x1) & (y > y0) & (y < y1)
    pts = np.stack([x[zone], y[zone]], 1)
    ins = in_polygon(pts, poly)
    v = np.zeros(len(pts))
    for p, op in pk:
        e = resample(p, 0.03)
        arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(e, axis=0), axis=1))])
        dd, ii = cKDTree(e).query(pts)
        al = arc[ii]
        if op:  # a hemmed opening
            v += np.where(ins & (dd < 3.2), band_detail(al, dd, True, 2.5, True), 0)
            t = (e[-1] - e[0]) / np.linalg.norm(e[-1] - e[0])
            for end in (e[0], e[-1]):  # bar tacks across the hem
                q = pts - end
                a_, b_ = q @ t, np.abs(q @ np.array([-t[1], t[0]]))
                bt = ins & (np.abs(a_) < 0.2) & (b_ < 1.1)
                v += np.where(bt, 0.3 + 0.08 * np.cos(2 * math.pi * b_ / 0.05), 0)
        else:
            v += np.where(ins, 0.2 * stitches(al, dd, 0.35) + 0.2 * stitches(al + 0.17, dd, 0.8) - 0.15 * gauss(dd, 0.06), 0)
    out = np.zeros_like(x)
    out[zone] = v
    return out


def pocket_lift(pts, pk):
    """how far a pocket stands off the body (cm): low at its stitched edges, a full layer
    at its open ones and in the middle"""
    from scipy.spatial import cKDTree
    ins = in_polygon(pts, pocket_polygon(pk, 0.2))
    st = np.concatenate([resample(p, 0.05) for p, op in pk if not op])
    d = cKDTree(st).query(pts)[0]
    return np.where(ins, 0.05 + 0.3 * smooth(0, 0.9, d), 0)


def cords():
    """the drawstrings, out of the eyelets and down over the chest: [(x, y, radius)] cm"""
    out = []
    for sx, c1, c2, c3 in ((1, (0.6, 9.5), (-0.8, 18.5), (-1.6, 27.5)), (-1, (-0.4, 9.0), (1.0, 19.0), (1.9, 28.5))):
        e = EYE * [sx, 1]
        c = resample(cubic(e, e + c1, e + c2, e + c3, 400), 0.25)
        arc = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(c, axis=0), axis=1))])
        r = np.full(len(c), 0.42)
        r[arc > arc[-1] - 3.0] = 0.5  # the aglet
        r[arc < 0.4] = 0.34  # going into the eyelet
        out.append(np.concatenate([c, r[:, None]], 1))
    return out


# ---------------------------------------------------------------- stage: plan
def plan():
    """the pattern as a picture, and the top layer's relief lit from the upper left (no
    Blender): to see the shape before rendering"""
    from PIL import Image, ImageDraw
    from scipy import ndimage
    from scipy.spatial import cKDTree
    pk = 8  # px per cm
    n = int(FRAME * pk)
    X = lambda p: ((np.asarray(p)[..., 0] - FRAME_X0) * pk, (np.asarray(p)[..., 1] - FRAME_Y0) * pk)
    rh = right_half(0.4)
    hem = resample(quad([HEM_X, LB], [0, LB + 2 * HEM['sag']], [-HEM_X, LB]), 0.4)
    pieces = [(opening_of(TOP_FRONT, 0.4), False)] + rh + [(hem, False)] + [(mirror(p), j) for p, j in reversed(rh)]
    im = Image.new('RGB', (n, n), (250, 250, 248))
    dr = ImageDraw.Draw(im)
    poly = np.concatenate([p for p, _ in pieces])
    xs, ys = X(poly)
    dr.polygon(list(zip(xs, ys)), fill=(225, 230, 236))
    for p, j in pieces:
        xs, ys = X(p)
        dr.line(list(zip(xs, ys)), fill=(200, 40, 40) if j else (40, 90, 200), width=3)
    sx, sy = X(seam_of(TOP_FRONT))
    dr.line(list(zip(sx, sy)), fill=(120, 120, 120), width=1)
    if TOP_FRONT:
        for c in zip_chains():
            xs, ys = X(c)
            dr.line(list(zip(xs, ys)), fill=(120, 120, 120), width=1)
        for pkt in (POCKETS if POCKET else []):
            for q, op in pkt:
                xs, ys = X(q)
                dr.line(list(zip(xs, ys)), fill=(40, 90, 200) if op else (90, 90, 90), width=2)
        if HOOD and G.get('cords'):
            for c in cords():
                xs, ys = X(c[:, :2])
                dr.line(list(zip(xs, ys)), fill=(160, 60, 160), width=3)
    for p0, c, p1, *_ in garment_folds(TOP_FRONT):
        q = quad(p0, c, p1, 40)
        xs, ys = X(q)
        dr.line(list(zip(xs, ys)), fill=(150, 150, 60), width=1)
    if SLEEVE and SLEEVE['kind'] == 'long':
        for sx in (1, -1):
            xs, ys = X(FOLD * [sx, 1])
            dr.line(list(zip(xs, ys)), fill=(30, 150, 60), width=2)
    im.save(os.path.join(A.dir, f'plan_{A.garment}_{A.side}.png'))
    # the relief: the top layer's height over a grid (round edge at the joined seams,
    # folds, the detail map) shaded by a light from the upper left
    g = (np.arange(n) + 0.5) / pk
    gx, gy = np.meshgrid(FRAME_X0 + g, FRAME_Y0 + g)
    mask = Image.new('L', (n, n), 0)
    xs, ys = X(poly)
    ImageDraw.Draw(mask).polygon(list(zip(xs, ys)), fill=255)
    inside = np.asarray(mask) > 127
    joined_pts = np.concatenate([resample(p, 0.1) for p, j in pieces if j])
    pts = np.stack([gx[inside], gy[inside]], 1)
    dj = cKDTree(joined_pts).query(pts)[0]
    z = np.zeros((n, n))
    z[inside] = ZJ + (ZT - ZJ) * round_edge(dj) + fold_field(pts[:, 0], pts[:, 1], TOP_FRONT, poly) * A.folds + lift_field(pts[:, 0], pts[:, 1])
    z[inside] += hood_field(pts[:, 0], pts[:, 1], TOP_FRONT, poly)
    if POCKET and TOP_FRONT:  # the pockets lie on the body (render: separate pieces)
        for pkt in POCKETS:
            z[inside] += pocket_lift(pts, pkt)
    det = detail_map(TOP_FRONT, True)
    dz = ndimage.zoom(det, pk / PXCM, order=1)[:n, :n] / 10.0
    z = z + np.where(inside, dz[:n, :n] * 0.5, 0)
    zy, zx = np.gradient(z * pk)
    L = np.array([-0.55, -0.6, 0.58])
    L /= np.linalg.norm(L)
    nz = 1 / np.sqrt(zx ** 2 + zy ** 2 + 1)
    sh = np.clip((-zx * L[0] - zy * L[1] + L[2]) * nz, 0, 1)
    img = np.where(inside, 40 + 200 * sh, 246)
    Image.fromarray(img.astype(np.uint8)).save(os.path.join(A.dir, f'relief_{A.garment}_{A.side}.png'))
    log('plan', A.garment, A.side, 'frame %.1f cm' % FRAME)


# ---------------------------------------------------------------- stage: shape
def shape():
    from scipy.spatial import cKDTree
    tri, _ = build_pattern(A.h)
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
        c = tv[f].mean(0)
        part.append(1 if rib_test(TOP_FRONT, c) or binding_test(c[None])[0] or band_test(c)[0] or hood_test(TOP_FRONT, c)[0] else 0)
    for f in bf:
        faces.append([bmap[i] for i in f])
        c = bv[f].mean(0)
        part.append(3 if rib_test(not TOP_FRONT, c) or binding_test(c[None])[0] or band_test(c)[0] or hood_test(not TOP_FRONT, c)[0] else 2)
    faces, part = np.array(faces), np.array(part)
    q = np.stack([pos[:, 0], -pos[:, 1]], 1)[faces]
    area = (q[:, 1, 0] - q[:, 0, 0]) * (q[:, 2, 1] - q[:, 0, 1]) - (q[:, 2, 0] - q[:, 0, 0]) * (q[:, 1, 1] - q[:, 0, 1])
    flip = (area > 0) != (part < 2)
    faces[flip] = faces[flip][:, ::-1]
    co = np.stack([pos[:, 0] / 100, -pos[:, 1] / 100, np.array(zs) / 100], 1)
    np.savez(os.path.join(A.dir, f'sim_{A.garment}_{A.side}.npz'), co=co, faces=faces, part=part, uv=pos)
    log('vertices', len(pos), 'faces', len(faces), 'joined', len(index))


def extras(tuv, tz, mats):
    """the pieces lying on the front: the pockets (cloth, sewn on), the drawstrings, the
    zip's slider; on the top layer's surface (pattern points tuv, heights tz cm)"""
    import bpy
    from mathutils import Vector
    from mathutils.geometry import delaunay_2d_cdt
    from scipy.spatial import cKDTree
    tree = cKDTree(tuv)

    def surf(q):
        d, i = tree.query(q, k=6)
        w = 1 / (d + 1e-3)
        return (tz[i] * w).sum(1) / w.sum(1)

    def plain(name, rough, spec):
        m = bpy.data.materials.new(name)
        m.use_nodes = True
        nt = m.node_tree
        b_ = nt.nodes.get('Principled BSDF')
        b_.inputs['Roughness'].default_value = rough
        b_.inputs['Specular IOR Level'].default_value = spec
        b_.inputs['Sheen Weight'].default_value = 0.4
        noise = nt.nodes.new('ShaderNodeTexNoise')
        noise.inputs['Scale'].default_value = 700.0
        bump = nt.nodes.new('ShaderNodeBump')
        bump.inputs['Distance'].default_value = 0.0006
        nt.links.new(noise.outputs['Fac'], bump.inputs['Height'])
        nt.links.new(bump.outputs['Normal'], b_.inputs['Normal'])
        mats.append(m)
        return m
    if POCKET:
        for k, pk in enumerate(POCKETS):
            poly = pocket_polygon(pk, 0.35)
            lo, hi = poly.min(0), poly.max(0)
            gx, gy = np.meshgrid(np.arange(lo[0], hi[0], 0.6), np.arange(lo[1], hi[1], 0.52))
            gx = gx + (np.arange(gx.shape[0])[:, None] % 2) * 0.3
            lat = np.stack([gx.ravel(), gy.ravel()], 1)
            lat = lat[in_polygon(lat, poly)]
            lat = lat[cKDTree(poly).query(lat)[0] > 0.25]
            verts = np.concatenate([poly, lat])
            nb = len(poly)
            r = delaunay_2d_cdt([Vector(v) for v in verts], [(i, (i + 1) % nb) for i in range(nb)], [list(range(nb))], 1, 1e-6, True)
            uv = np.array([[v.x, v.y] for v in r[0]])
            z = surf(uv) + pocket_lift(uv, pk) - 0.02
            fc = np.array(r[2])
            q = np.stack([uv[:, 0], -uv[:, 1]], 1)[fc]
            area = (q[:, 1, 0] - q[:, 0, 0]) * (q[:, 2, 1] - q[:, 0, 1]) - (q[:, 2, 0] - q[:, 0, 0]) * (q[:, 1, 1] - q[:, 0, 1])
            fc[area < 0] = fc[area < 0][:, ::-1]  # facing up
            me = bpy.data.meshes.new(f'pocket{k}')
            me.from_pydata(np.stack([uv[:, 0] / 100, -uv[:, 1] / 100, z / 100], 1).tolist(), [], fc.tolist())
            me.update()
            uvl = me.uv_layers.new(name='pattern')
            li = np.array([l.vertex_index for l in me.loops])
            uvl.data.foreach_set('uv', uv[li].astype(np.float32).ravel())
            me.polygons.foreach_set('use_smooth', np.ones(len(me.polygons), bool))
            ob = bpy.data.objects.new(f'pocket{k}', me)
            bpy.context.scene.collection.objects.link(ob)
            ob.data.materials.append(mats[1])
            sd = ob.modifiers.new('sub', 'SUBSURF')
            sd.levels = sd.render_levels = 1
            so = ob.modifiers.new('solid', 'SOLIDIFY')
            so.thickness = 0.0014
            so.offset = -1
            so.use_rim = True
        log('pockets', len(POCKETS))
    if G.get('cords'):
        cm = plain('cord', 0.7, 0.35)
        for k, c in enumerate(cords()):
            z = surf(c[:, :2]) + c[:, 2] * 0.8
            z[:2] -= 0.25  # out of the eyelet
            cu = bpy.data.curves.new(f'cord{k}', 'CURVE')
            cu.dimensions = '3D'
            cu.bevel_depth = 0.01
            cu.bevel_resolution = 4
            cu.use_fill_caps = True
            sp = cu.splines.new('POLY')
            sp.points.add(len(c) - 1)
            for i, (x, y, rr) in enumerate(c):
                sp.points[i].co = (x / 100, -y / 100, z[i] / 100, 1)
                sp.points[i].radius = rr
            ob = bpy.data.objects.new(f'cord{k}', cu)
            cu.materials.append(cm)
            bpy.context.scene.collection.objects.link(ob)
        log('cords')
    if ZIP:
        pm_ = plain('pull', 0.32, 0.6)
        for name, (cx, cy), (sx, sy, sz), lift in (('slider', (0.0, VB[1] + 1.9), (1.5, 2.8, 0.5), 0.3),
                                                  ('tab', (0.0, VB[1] + 5.0), (1.1, 4.2, 0.16), 0.48)):
            zc = float(surf(np.array([[cx, cy]]))[0]) + lift
            bpy.ops.mesh.primitive_cube_add(size=1, location=(cx / 100, -cy / 100, zc / 100))
            ob = bpy.context.active_object
            ob.name = name
            ob.scale = (sx / 100, sy / 100, sz / 100)
            bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
            bv = ob.modifiers.new('bevel', 'BEVEL')
            bv.width = min(sx, sy, sz) * 0.3 / 100
            bv.segments = 3
            ob.data.materials.append(pm_)
        log('zip slider')


# ---------------------------------------------------------------- stage: render
def render():
    import bpy
    from mathutils import Vector
    from scipy.spatial import cKDTree
    d = np.load(os.path.join(A.dir, f'sim_{A.garment}_{A.side}.npz'))
    co, fac, part, uvp = d['co'], d['faces'], d['part'], d['uv']
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scn = bpy.context.scene
    me = bpy.data.meshes.new('cloth')
    me.from_pydata(co.tolist(), [], fac.tolist())
    me.update()
    uvl = me.uv_layers.new(name='pattern')
    li = np.array([l.vertex_index for l in me.loops])
    uvl.data.foreach_set('uv', uvp[li].astype(np.float32).ravel())
    me.polygons.foreach_set('material_index', part.astype(np.int32))
    me.polygons.foreach_set('use_smooth', np.ones(len(part), bool))
    obj = bpy.data.objects.new('cloth', me)
    scn.collection.objects.link(obj)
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
    seam = in_top & in_bot
    se = edges[seam[edges[:, 0]] & seam[edges[:, 1]]]
    t = np.linspace(0, 1, 9)[None, :, None]
    sp = (vuv[se[:, 0]][:, None] * (1 - t) + vuv[se[:, 1]][:, None] * t).reshape(-1, 2)
    dseam = cKDTree(sp).query(vuv)[0]
    r = round_edge(dseam)
    vco[:, 2] = np.where(seam, ZJ, np.where(in_top, ZJ + (ZT - ZJ) * r, ZJ - (ZJ - ZB) * r)) / 100
    ecount = np.zeros(len(edges), np.int32)
    ekey = {tuple(sorted(e)): k for k, e in enumerate(edges.tolist())}
    for f0, n in zip(ls, lt):
        vv = lvi[f0:f0 + n]
        for a_, b_ in zip(vv, np.roll(vv, -1)):
            ecount[ekey[(min(a_, b_), max(a_, b_))]] += 1
    open_v = np.unique(edges[ecount == 1])
    rim = np.concatenate([np.nonzero(in_top & in_bot)[0], open_v[in_top[open_v]]])
    dz = fold_field(vuv[top, 0], vuv[top, 1], TOP_FRONT, vuv[rim]) * A.folds
    dz += lift_field(vuv[top, 0], vuv[top, 1])
    dz += hood_field(vuv[top, 0], vuv[top, 1], TOP_FRONT, vuv[rim])
    vco[top, 2] += dz / 100
    me.vertices.foreach_set('co', vco.ravel())
    me.update()
    log('folds: %d vertices lifted, max %.2f mm' % (top.sum(), dz.max() * 10))
    vg = obj.vertex_groups.new(name='thick')
    w = np.clip(dseam / (2.5 * GAP), 0, 1)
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
        top_ = base in (0, 1)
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
        tex.image = det_top if top_ else det_bot
        tex.interpolation = 'Cubic'
        tex.extension = 'EXTEND'
        Lk.new(mp.outputs['Vector'], tex.inputs['Vector'])
        noise = N.new('ShaderNodeTexNoise')
        noise.inputs['Scale'].default_value = 900.0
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
    if TOP_FRONT and (POCKET or ZIP or G.get('cords')):
        extras(vuv[top], vco[top, 2] * 100, mats)

    bpy.ops.mesh.primitive_plane_add(size=4, location=(0, -(FRAME_Y0 + FRAME / 2) / 100, 0))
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
    el, az, soft = (math.radians(v) for v in A.sun)
    sun = bpy.data.lights.new('key', 'SUN')
    sun.angle = soft
    sun.energy = 3.2
    so_ = bpy.data.objects.new('key', sun)
    dv = Vector((math.cos(el) * math.cos(az), math.cos(el) * math.sin(az), math.sin(el)))
    so_.rotation_euler = (-dv).to_track_quat('-Z', 'Y').to_euler()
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
    scn.view_settings.view_transform = 'Standard'
    st = scn.render.image_settings
    st.media_type = 'MULTI_LAYER_IMAGE'
    st.file_format = 'OPEN_EXR_MULTILAYER'
    st.color_depth = '32'
    st.exr_codec = 'ZIP'
    for tag, base in (('W', 1.0), ('B', 0.0)):
        for m in mats:
            m.node_tree.nodes.get('Principled BSDF').inputs['Base Color'].default_value = (base, base, base, 1)
        scn.render.filepath = os.path.join(A.dir, f'{tag}_{A.garment}_{A.side}.exr')
        log('render', tag, A.res, A.samples)
        bpy.ops.render.render(write_still=True)
    log('rendered')


# ---------------------------------------------------------------- stage: maps
def read_exr(path):
    import OpenEXR
    out = {}
    with OpenEXR.File(path, separate_channels=True) as f:
        for part in f.parts:
            for k, v in part.channels.items():
                out[k] = np.array(v.pixels, dtype=np.float32)
    return out


UV_Q, UV0 = 100.0, -96.0  # uv grid: (cm - UV0) * UV_Q as integers (0.1 mm)
LUMA = np.array([0.2126, 0.7152, 0.0722], np.float32)


def maps():
    from PIL import Image
    from scipy import ndimage
    w = read_exr(os.path.join(A.dir, f'W_{A.garment}_{A.side}.exr'))
    b = read_exr(os.path.join(A.dir, f'B_{A.garment}_{A.side}.exr'))
    rgb = lambda d: np.stack([d['ViewLayer.Combined.' + c] for c in 'RGB'], -1)
    Wc, Bc = rgb(w), rgb(b)
    res = Wc.shape[0]
    D = np.maximum((Wc - Bc) @ LUMA, 0)
    G_ = np.maximum(Bc @ LUMA, 0)
    Aw = np.clip(w['ViewLayer.Combined.A'], 0, 1)
    Ab = np.clip(b['ViewLayer.Combined.A'], 0, 1)
    pm = np.clip(w['ViewLayer.pm.X'], 0, 1)
    with np.errstate(invalid='ignore', divide='ignore'):
        U = np.where(pm > 1e-3, w['ViewLayer.uv.R'] / pm, np.nan)
        V = np.where(pm > 1e-3, w['ViewLayer.uv.G'] / pm, np.nan)
    full = pm > 0.999
    # the light in the middle of the chest is 1 (kaos3d.py)
    neck_d = FD if TOP_FRONT else BD
    chest = full & (np.abs(U) < 0.25 * W) & (V > neck_d + 5) & (V < min(neck_d + 5 + 0.45 * LB, LB - 4))
    ref = float(np.median(D[chest]))
    g0 = 0.9 * float(np.median(G_[chest]))
    G_ = np.maximum(G_ - g0 * Ab, 0)
    Dn, Gn = D / ref, G_ / ref
    dmax = float(np.ceil(np.percentile(Dn[Aw > 0.5], 99.995) * 100) / 100)
    gmax = float(np.ceil(np.percentile(Gn[Aw > 0.5], 99.995) * 1000) / 1000)
    log('ref %.4f  shade p1/50/99 %s  dmax %.2f  sheen veil %.4f taken off, gmax %.3f' % (
        ref, np.percentile(Dn[full], [1, 50, 99]).round(3), dmax, g0 / ref, gmax))
    e8 = lambda x, m: np.round(255 * np.sqrt(np.clip(x / m, 0, 1))).astype(np.uint8)
    out = A.out or os.path.join(A.dir, 'app')
    os.makedirs(out, exist_ok=True)
    tag = f'{A.garment}3d_{A.side}'
    Image.fromarray(e8(Dn, dmax), 'L').save(os.path.join(out, f'{tag}_shade.webp'), quality=92, method=6)
    Image.fromarray(e8(Gn, gmax), 'L').save(os.path.join(out, f'{tag}_gloss.webp'), quality=88, method=6)
    m8 = lambda x: np.round(255 * np.clip(x, 0, 1)).astype(np.uint8)
    Image.fromarray(np.stack([m8(Ab), m8(Aw), m8(pm)], -1), 'RGB').save(os.path.join(out, f'{tag}_mask.png'), optimize=True)
    ST = 4
    ok = pm > 0.5
    _, (iy, ix) = ndimage.distance_transform_edt(~ok, return_indices=True)
    Uf, Vf = U[iy, ix], V[iy, ix]
    gi = np.minimum(np.arange(0, res + ST, ST), res - 1)
    gu = np.round((Uf[np.ix_(gi, gi)] - UV0) * UV_Q).astype(np.int32)
    gv = np.round((Vf[np.ix_(gi, gi)] - UV0) * UV_Q).astype(np.int32)
    assert gu.min() >= 0 and gv.min() >= 0 and max(gu.max(), gv.max()) < 65536
    diff = lambda g: np.concatenate([g[:, :1], np.diff(g, axis=1)], 1).astype(np.int16)
    raw = np.concatenate([diff(gu).ravel(), diff(gv).ravel()]).tobytes()
    uvz = zlib.compress(raw, 9)
    py, px = np.nonzero(ok)
    gy, gx = py / ST, px / ST
    j0, i0 = np.minimum(gy.astype(int), len(gi) - 2), np.minimum(gx.astype(int), len(gi) - 2)
    fy, fx = gy - j0, gx - i0
    bil = lambda g: ((g[j0, i0] * (1 - fx) + g[j0, i0 + 1] * fx) * (1 - fy) + (g[j0 + 1, i0] * (1 - fx) + g[j0 + 1, i0 + 1] * fx) * fy) / UV_Q + UV0
    pxcm = res / FRAME
    err = np.hypot(bil(gu) - U[ok], bil(gv) - V[ok]) * pxcm
    log('uv grid %dx%d, %d bytes; error px p50 %.3f p99 %.3f p99.9 %.3f max %.2f' % (
        len(gi), len(gi), len(uvz), *np.percentile(err, [50, 99, 99.9]), err.max()))
    meta = dict(garment=A.garment, side=A.side, res=res, frame=dict(x0=FRAME_X0, y0=FRAME_Y0, side=FRAME),
                shape=dict(W=W, Lb=LB, fd=FD, bd=BD, size=G['size']),
                shade=dict(max=dmax, enc='sqrt'), gloss=dict(max=gmax, enc='sqrt', veil=round(g0 / ref, 5)),
                uv=dict(step=ST, n=len(gi), q=UV_Q, o=UV0, enc='base64 of zlib int16 row-diff, u then v',
                        data=base64.b64encode(uvz).decode('ascii')),
                ref=ref)
    with open(os.path.join(out, f'{tag}.json'), 'w') as f:
        json.dump(meta, f, indent=1)
    for k in sorted(os.listdir(out)):
        if k.startswith(tag):
            log('  %-30s %8d' % (k, os.path.getsize(os.path.join(out, k))))

    # previews: a few cloth colours on a light table, with a test print on the chest
    def lin(h):
        v = np.array([int(h[i:i + 2], 16) for i in (1, 3, 5)]) / 255
        return np.where(v <= 0.04045, v / 12.92, ((v + 0.055) / 1.055) ** 2.4)

    def srgb(x):
        x = np.clip(x, 0, 1)
        return np.round(255 * np.where(x <= 0.0031308, x * 12.92, 1.055 * x ** (1 / 2.4) - 0.055)).astype(np.uint8)

    Dq = (e8(Dn, dmax) / 255.0) ** 2 * dmax
    Gq = (e8(Gn, gmax) / 255.0) ** 2 * gmax
    pw = min(26.0, 0.55 * W)
    top = neck_d + 6
    pu, pv = (U + pw / 2) / pw, (V - top) / pw
    inside = ok & (pu >= 0) & (pu < 1) & (pv >= 0) & (pv < 1)
    cell = (np.floor(np.nan_to_num(pu) * 13).astype(int) + np.floor(np.nan_to_num(pv) * 13).astype(int)) % 2
    ring = np.abs(np.hypot(np.nan_to_num(pu) - 0.5, np.nan_to_num(pv) - 0.5) - 0.3) < 0.02
    ink = np.where(ring[..., None], lin('#f2c230'), np.where(cell[..., None] == 1, lin('#c8102e'), lin('#f4f4f2')))
    ia = (inside * pm)[..., None]
    bgc = lin('#efede8')
    tiles = []
    for name in ('#ffffff', '#101010', '#1f2a44', '#9a9a9a', '#b22234', '#2e6b3a'):
        c = np.maximum(lin(name), 0.0095)
        Al = Ab + (Aw - Ab) * float(c @ LUMA)
        shirt = c * Dq[..., None] + Gq[..., None]
        printed = ink * Dq[..., None] + 0.8 * Gq[..., None]
        x = shirt * (1 - ia) + printed * ia
        x = np.where(x <= 0.85, x, 0.85 + 0.15 * np.tanh((x - 0.85) / 0.15))
        o = x + (1 - Al[..., None]) * bgc
        tiles.append(srgb(o))
    sheet = np.concatenate([np.concatenate(tiles[:3], 1), np.concatenate(tiles[3:], 1)], 0)
    Image.fromarray(sheet).save(os.path.join(A.dir, f'look_{A.garment}_{A.side}.png'))
    log('preview', os.path.join(A.dir, f'look_{A.garment}_{A.side}.png'))


if A.stage == 'plan':
    plan()
elif A.stage == 'shape':
    shape()
elif A.stage == 'render':
    render()
else:
    maps()
