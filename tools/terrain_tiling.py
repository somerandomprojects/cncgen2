"""Lists the rates (repeats per metre) a level's terrain shaders sample each layer texture at.

Usage: python -I tools/terrain_tiling.py <shaderdb-file> <asm-dir>
(the level's `shaderdb` resource from `cargo run --example shader_dump dump shaderdb <dir>`, and
its disassembly from `tools/dxbc_disasm.py`).

The terrain pixel shaders (those reading `texture_globalColorMap`) sample each layer texture at
world xz times a literal rate (`mul rN, v1.xzxz, l(a, a, b, b)`). Which texture a register holds
is in the database's permutation records: runs of (u32 register, u32 0, 144-byte name) entries
0x98 bytes apart. A shader is paired with the records whose layer registers are exactly its
`texture_Texture*` registers, and only where those records all bind the same names.

A texture shared by two layers shows two rates; `terrain.rs` resolves those per layer. A texture
read for one channel only (a layer's detail mask) also shows which channel: the source swizzle's
component at the destination's position (`sample r0.z, ..., t7.xzyw` reads y).
"""

import glob
import os
import re
import struct
import sys
from collections import defaultdict

ENTRY_STRIDE = 0x98


def records(db):
    entries = []
    for m in re.finditer(rb"_Rts/Art/[\x20-\x7e]+\x00", db):
        at = m.start() - 8
        slot, zero = struct.unpack_from("<II", db, at)
        if zero == 0 and slot < 32:
            entries.append((at, slot, m.group()[:-1].decode().split("/")[-1].lower()))
    runs = []
    for e in entries:
        if runs and e[0] - runs[-1][-1][0] == ENTRY_STRIDE:
            runs[-1].append(e)
        else:
            runs.append([e])
    by_registers = defaultdict(set)
    for run in runs:
        by_registers[tuple(sorted(s for _, s, _ in run))].add(tuple(sorted((s, n) for _, s, n in run)))
    return by_registers


def sample_rates(asm):
    """Rates each texture register is sampled at: tracks registers set to world xz × literal."""
    live, rates = {}, defaultdict(set)
    for line in asm.splitlines():
        m = re.match(r"\s*mul (r\d+)\.\w+, v1\.xzxz, l\(([-\d.]+), [-\d.]+, ([-\d.]+), [-\d.]+\)", line)
        if m:
            live[(m.group(1), "xy")] = float(m.group(2))
            live[(m.group(1), "zw")] = float(m.group(3))
            continue
        m = re.match(r"\s*sample\w* r\d+\.\w+, (r\d+)\.(\w\w)\w*, t(\d+)\.", line)
        if m and (m.group(1), m.group(2)) in live:
            rates[int(m.group(3))].add(live[(m.group(1), m.group(2))])
    return rates


def mask_channels(asm):
    """The channel each texture register is read for where a sample writes a single component."""
    channels = defaultdict(set)
    for m in re.finditer(r"sample\w*\([^)]*\)\([^)]*\) r\d+\.([xyzw]), r\d+\.\w+, t(\d+)\.(\w{4})", asm):
        channels[int(m.group(2))].add(m.group(3)["xyzw".index(m.group(1))])
    return channels


def main():
    db = open(sys.argv[1], "rb").read()
    by_registers = records(db)
    found = defaultdict(set)
    masks = defaultdict(set)
    for path in sorted(glob.glob(os.path.join(sys.argv[2], "*_ps_*.asm"))):
        asm = open(path, encoding="latin-1").read()
        if "texture_globalColorMap" not in asm:
            continue
        declared = {int(m.group(2)): m.group(1) for m in re.finditer(r"// (texture_\w+)\s+texture\s+float4\s+2d\s+t(\d+)", asm)}
        layer_registers = tuple(sorted(r for r, name in declared.items() if name.startswith("texture_Texture")))
        candidates = by_registers.get(layer_registers, set())
        if len(candidates) != 1:
            continue
        names = dict(next(iter(candidates)))
        for register, rates in sample_rates(asm).items():
            if register in names:
                found[names[register]].add(tuple(sorted(rates)))
        for register, channels in mask_channels(asm).items():
            if register in names:
                masks[names[register]] |= channels
    for name, rates in sorted(found.items()):
        print(name, sorted(rates), "channel " + "".join(sorted(masks[name])) if name in masks else "")


if __name__ == "__main__":
    main()
