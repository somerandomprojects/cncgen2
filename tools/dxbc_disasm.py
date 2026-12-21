"""Extracts and disassembles the DXBC blobs in Frostbite shader databases.

Usage: python -I tools/dxbc_disasm.py <out-dir> <db-file>...
(db files come from `cargo run --example shader_dump dump shaderdb <dir>`; `systems/shaderprogramdb`
and the per-level `shaderdb` resources.)

Each blob becomes `<db>/<index>_<name>.asm`; `index.tsv` lists offset, size, shader stage and the
closest preceding name in the database. Disassembly uses `D3DDisassemble` from d3dcompiler_47 (the
game ships the 32-bit d3dcompiler_46, which a 64-bit Python cannot load; the output is identical
for DXBC).
"""

import ctypes
import hashlib
import os
import re
import struct
from bisect import bisect_left as bisect
import sys

_NAME = re.compile(rb"[A-Za-z0-9_][\x20-\x7e]{5,}\x00")


def load_compiler():
    for dll in ("d3dcompiler_47.dll", "d3dcompiler_46.dll"):
        try:
            lib = ctypes.WinDLL(dll)
        except OSError:
            continue
        fn = lib.D3DDisassemble
        fn.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_uint, ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
        fn.restype = ctypes.c_long
        return fn
    sys.exit("no d3dcompiler DLL found")


def disassemble(fn, blob):
    out = ctypes.c_void_p()
    buf = ctypes.create_string_buffer(blob, len(blob))
    hr = fn(buf, len(blob), 0, None, ctypes.byref(out))
    if hr < 0:
        return f"; D3DDisassemble failed: {hr & 0xffffffff:#x}\n"
    # ID3DBlob vtable: QueryInterface, AddRef, Release, GetBufferPointer, GetBufferSize.
    vtbl = ctypes.cast(ctypes.cast(out, ctypes.POINTER(ctypes.c_void_p))[0], ctypes.POINTER(ctypes.c_void_p))
    proto = ctypes.WINFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p)
    ptr = proto(vtbl[3])(out)
    size = ctypes.WINFUNCTYPE(ctypes.c_size_t, ctypes.c_void_p)(vtbl[4])(out)
    text = ctypes.string_at(ptr, size).decode("latin-1").rstrip("\x00")
    ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(vtbl[2])(out)
    return text


def stage(blob):
    for chunk in (b"SHDR", b"SHEX"):
        at = blob.find(chunk)
        if at >= 0:
            kind = struct.unpack_from("<H", blob, at + 10)[0]
            return {0: "ps", 1: "vs", 2: "gs", 3: "hs", 4: "ds", 5: "cs"}.get(kind, "??")
    return "??"


def main():
    out_root, dbs = sys.argv[1], sys.argv[2:]
    fn = load_compiler()
    for db in dbs:
        data = open(db, "rb").read()
        out = os.path.join(out_root, os.path.basename(db).split(".")[0])
        os.makedirs(out, exist_ok=True)
        rows, seen = [], {}
        blobs = []
        for m in re.finditer(b"DXBC", data):
            at = m.start()
            if blobs and at < blobs[-1][0] + blobs[-1][1]:
                continue
            blobs.append((at, struct.unpack_from("<I", data, at + 24)[0]))
        inside = lambda pos: any(a <= pos < a + n for a, n in blobs[max(0, bisect(blobs, (pos,)) - 1) :][:2])
        names = [(m.start(), m.group()[:-1].decode()) for m in _NAME.finditer(data) if not inside(m.start())]
        ni = 0
        for idx, (at, size) in enumerate(blobs):
            blob = data[at : at + size]
            st = stage(blob)
            if st == "??":
                # Input-layout signatures (ISGN only), not programs.
                continue
            while ni + 1 < len(names) and names[ni + 1][0] < at:
                ni += 1
            name = names[ni][1] if names and names[ni][0] < at else ""
            digest = hashlib.sha1(blob).hexdigest()[:12]
            safe = re.sub(r"[^A-Za-z0-9_.=-]+", "_", name)[-80:]
            rows.append(f"{idx}\t{at:#x}\t{size}\t{st}\t{digest}\t{name}")
            if digest in seen:
                continue
            seen[digest] = idx
            with open(os.path.join(out, f"{idx:05d}_{st}_{safe}.asm"), "w") as f:
                f.write(f"// {db} offset {at:#x} size {size} name {name}\n")
                f.write(disassemble(fn, blob))
        with open(os.path.join(out, "index.tsv"), "w") as f:
            f.write("\n".join(rows) + "\n")
        print(f"{db}: {len(rows)} blobs, {len(seen)} unique")


main()
