"""Pixel-match helpers: the original's camera from a capture dump, and image comparison.

usage:
    pm.py view <dump dir>
        prints the captured main view as CNC_VIEW wants it: eye x,y,z, forward x,y,z, fov (game
        space, degrees)
    pm.py gbuffer <dump dir> <target>
        prints the path of the original's G-buffer target (0 normal, 1 albedo) as the lighting
        pass reads it (after the decals)
    pm.py compare <original.png> <ours.png> <out prefix> [label]
        per-region error metrics (stdout, one table) plus <prefix>_diff.png (|ours - original|
        x4) and <prefix>_sbs.png (original | ours | diff)
    pm.py table <results.tsv>...
        joins metric rows written by compare (to <prefix>.tsv) into one table

Metrics on display values (0..255): MAE, the luminance bias (ours - original, Rec. 709 luma),
the per-channel colour bias, and SSIM of the luma (11x11 Gaussian window, as Wang et al.).
Regions: the whole frame and a 3x3 grid (rows top/mid/bottom, columns left/mid/right).
"""

import math
import os
import re
import sys
from collections import Counter

import numpy as np
from PIL import Image


def parse_matrix(text):
    rows = [r.split() for r in text.strip().strip("[]").split("|")]
    return [[float(x) for x in r] for r in rows]


def view(dump):
    """The most common (cameraPos, viewMatrix, projMatrix) of the frame's 16:9 perspective views."""
    found = Counter()
    for name in sorted(os.listdir(os.path.join(dump, "cbuffers"))):
        text = open(os.path.join(dump, "cbuffers", name)).read()
        pos = re.search(r"^\s*cameraPos = (.+)$", text, re.M)
        vm = re.search(r"^\s*viewMatrix = (\[.+\])$", text, re.M)
        pm = re.search(r"^\s*projMatrix = (\[.+\])$", text, re.M)
        if not (pos and vm and pm):
            continue
        p = parse_matrix(pm.group(1))
        if p[2][3] != -1 or abs(p[0][0] / p[1][1] - 720 / 1280) > 1e-3:
            continue
        found[(pos.group(1), vm.group(1), pm.group(1))] += 1
    if not found:
        raise SystemExit("no main view in " + dump)
    (pos, vm, pm), _ = found.most_common(1)[0]
    eye = [float(x) for x in pos.split()]
    m = parse_matrix(vm)
    # Row vectors (p . M): the third column of the rotation is the view +Z axis in the world;
    # the camera looks down view -Z.
    forward = [-m[0][2], -m[1][2], -m[2][2]]
    fov = 2 * math.degrees(math.atan(1 / parse_matrix(pm)[1][1]))
    return ",".join("%.5f" % v for v in eye + forward + [fov])


def gbuffer(dump, index):
    """The last saved image of the G-buffer pass's render target `index`."""
    targets = None
    rts = []
    for line in open(os.path.join(dump, "frame.txt")):
        t = line.strip()
        if re.match(r"^\d+ \S+ \[", t):
            if len(rts) == 4:
                targets = rts
                break
            rts = []
        m = re.match(r"^RT(\d) .*?\((\d+)\) 1280x720 R8G8B8A8_UNORM", t)
        if m:
            rts.append(m.group(2))
    if targets is None:
        raise SystemExit("no G-buffer pass in " + dump)
    images = sorted(f for f in os.listdir(os.path.join(dump, "images")) if f.endswith("_pass_%s.png" % targets[index]))
    return os.path.join(dump, "images", images[-1])


def load(path):
    return np.asarray(Image.open(path).convert("RGB"), dtype=np.float64)


LUMA = np.array([0.2126, 0.7152, 0.0722])


def gaussian_blur(x, sigma=1.5, radius=5):
    k = np.exp(-0.5 * (np.arange(-radius, radius + 1) / sigma) ** 2)
    k /= k.sum()
    pad = np.pad(x, radius, mode="reflect")
    tmp = sum(k[i] * pad[:, i : i + x.shape[1]] for i in range(len(k)))
    tmp = tmp[radius:-radius, :] if radius else tmp
    pad = np.pad(tmp, ((radius, radius), (0, 0)), mode="reflect")
    return sum(k[i] * pad[i : i + x.shape[0], :] for i in range(len(k)))


def ssim_map(a, b):
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    mu_a, mu_b = gaussian_blur(a), gaussian_blur(b)
    var_a = gaussian_blur(a * a) - mu_a**2
    var_b = gaussian_blur(b * b) - mu_b**2
    cov = gaussian_blur(a * b) - mu_a * mu_b
    return ((2 * mu_a * mu_b + c1) * (2 * cov + c2)) / ((mu_a**2 + mu_b**2 + c1) * (var_a + var_b + c2))


REGIONS = ["all"] + ["%s-%s" % (r, c) for r in ("top", "mid", "bot") for c in ("left", "mid", "right")]
COLUMNS = ["mae", "luma_bias", "r_bias", "g_bias", "b_bias", "ssim"]


def metrics(orig, ours):
    diff = ours - orig
    la, lb = orig @ LUMA, ours @ LUMA
    ssim = ssim_map(la, lb)
    h, w = la.shape
    out = {}
    for name in REGIONS:
        if name == "all":
            sl = (slice(None), slice(None))
        else:
            r, c = name.split("-")
            ri, ci = ("top", "mid", "bot").index(r), ("left", "mid", "right").index(c)
            sl = (slice(ri * h // 3, (ri + 1) * h // 3), slice(ci * w // 3, (ci + 1) * w // 3))
        d = diff[sl]
        out[name] = [
            np.abs(d).mean(),
            (lb[sl] - la[sl]).mean(),
            d[..., 0].mean(),
            d[..., 1].mean(),
            d[..., 2].mean(),
            ssim[sl].mean(),
        ]
    return out


def compare(orig_path, ours_path, prefix, label=None):
    orig, ours = load(orig_path), load(ours_path)
    if orig.shape != ours.shape:
        raise SystemExit("size mismatch: %s vs %s" % (orig.shape, ours.shape))
    m = metrics(orig, ours)
    label = label or os.path.basename(prefix)
    with open(prefix + ".tsv", "w") as f:
        for region in REGIONS:
            f.write("\t".join([label, region] + ["%.4f" % v for v in m[region]]) + "\n")
    diff = np.clip(np.abs(ours - orig) * 4, 0, 255).astype(np.uint8)
    Image.fromarray(diff).save(prefix + "_diff.png")
    sbs = np.concatenate([orig.astype(np.uint8), ours.astype(np.uint8), diff], axis=1)
    Image.fromarray(sbs).save(prefix + "_sbs.png")
    print_table([[label, r] + m[r] for r in REGIONS])


def print_table(rows):
    print("%-22s %-10s %7s %9s %7s %7s %7s %6s" % ("pose", "region", *COLUMNS))
    for row in rows:
        print("%-22s %-10s %7.2f %+9.2f %+7.2f %+7.2f %+7.2f %6.3f" % tuple(row))


def table(paths):
    rows = []
    for p in paths:
        for line in open(p):
            f = line.rstrip("\n").split("\t")
            rows.append(f[:2] + [float(x) for x in f[2:]])
    print_table(rows)


def main(argv):
    if len(argv) >= 2 and argv[0] == "view":
        print(view(argv[1]))
    elif len(argv) >= 3 and argv[0] == "gbuffer":
        print(gbuffer(argv[1], int(argv[2])))
    elif len(argv) >= 4 and argv[0] == "compare":
        compare(argv[1], argv[2], argv[3], argv[4] if len(argv) > 4 else None)
    elif len(argv) >= 2 and argv[0] == "table":
        table(argv[1:])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
